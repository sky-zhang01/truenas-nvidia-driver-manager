//! Whitelisted safe NVIDIA kernel module parameters (`NVreg_*`).
//!
//! Configured parameters are packaged into `nvidia.raw` as `/usr/lib/modprobe.d/nvm-nvreg.conf`,
//! verified pre-delivery against the squashfs artifact, verified post-switch against
//! `/proc/driver/nvidia/params` (`<ShortName>: <u32>`), and read back on the home page.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::codes::*;
use crate::facts::{EntryKind, Reading};
use crate::host::{At, Cmd, Host};
use crate::runner::build::{check_failure, Artifact, BuildFailure};
use crate::runner::RunCtx;
use crate::task_state::ReadingJson;

/// The file name of the generated modprobe rule. It deliberately avoids `gpu_unlock` and
/// `gpu-unlock` substrings so it never collides with `gpu_unlock::artifact` checks.
pub const CONF_FILE_NAME: &str = "nvm-nvreg.conf";

/// The member path inside `nvidia.raw`.
pub const CONF_MEMBER: &str = "usr/lib/modprobe.d/nvm-nvreg.conf";

/// The host path exposed through TrueNAS's `/usr` sysext overlay (`/lib -> /usr/lib`).
pub const CONF_HOST_PATH: &str = "/usr/lib/modprobe.d/nvm-nvreg.conf";

/// Procfs file exposing active NVIDIA kernel module parameter values as `<ShortName>: <u32>`.
///
/// Upstream NVIDIA drivers register `NVreg_*` module parameters with sysfs permission `0`, so
/// `/sys/module/nvidia/parameters/NVreg_*` is omitted on normal installs; `/proc/driver/nvidia/params`
/// is the live readback surface.
pub const PROC_PARAMS_PATH: &str = "/proc/driver/nvidia/params";

/// Host sysfs directory of the loaded `nvidia` module, used on Home to distinguish an unloaded
/// module from a missing `/proc/driver/nvidia/params` file.
const SYSFS_MODULE_DIR: &str = "/sys/module/nvidia";

/// Extraction directory below the task directory for pre-delivery verification.
pub const INSPECT_DIR: &str = "inspect-nvreg";

pub const PARAM_ENABLE_RESIZABLE_BAR: &str = "NVreg_EnableResizableBar";
pub const PARAM_DYNAMIC_POWER_MANAGEMENT: &str = "NVreg_DynamicPowerManagement";
pub const PARAM_ENABLE_STREAM_MEM_OPS: &str = "NVreg_EnableStreamMemOPs";
pub const PARAM_ENABLE_GPU_FIRMWARE: &str = "NVreg_EnableGpuFirmware";

/// The strict four-parameter whitelist in canonical output order.
pub const ALLOWED_PARAMS: [&str; 4] = [
    PARAM_ENABLE_RESIZABLE_BAR,
    PARAM_DYNAMIC_POWER_MANAGEMENT,
    PARAM_ENABLE_STREAM_MEM_OPS,
    PARAM_ENABLE_GPU_FIRMWARE,
];

/// Exact excluded or banned parameter names (defense-in-depth alongside the strict whitelist).
pub const BANNED_PARAMS: [&str; 8] = [
    "NVreg_UsePageAttributeTable",
    "NVreg_TemporaryFilePath",
    "NVreg_InitializeSystemMemoryAllocations",
    "NVreg_EnableDbgBreakpoint",
    "NVreg_ModifyDeviceFiles",
    "NVreg_RestrictProfilingToAdminUsers",
    "NVreg_EnableDebuggerInterface",
    "NVreg_RegistryDwords",
];

/// Banned parameter families matched by prefix.
pub const BANNED_PREFIXES: [&str; 2] = ["NVreg_RegistryDwords", "NVreg_DeviceFile"];

pub fn is_allowed_param_name(name: &str) -> bool {
    ALLOWED_PARAMS.contains(&name)
}

pub fn is_banned_param_name(name: &str) -> bool {
    BANNED_PARAMS.contains(&name)
        || BANNED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

pub fn param_value_ok(name: &str, value: u8) -> bool {
    match name {
        PARAM_ENABLE_RESIZABLE_BAR | PARAM_ENABLE_STREAM_MEM_OPS | PARAM_ENABLE_GPU_FIRMWARE => {
            value <= 1
        }
        PARAM_DYNAMIC_POWER_MANAGEMENT => value <= 3,
        _ => false,
    }
}

/// Map a whitelisted `NVreg_*` parameter name to its short key in `/proc/driver/nvidia/params`.
pub fn proc_param_name(name: &str) -> Option<&'static str> {
    match name {
        PARAM_ENABLE_RESIZABLE_BAR => Some("EnableResizableBar"),
        PARAM_DYNAMIC_POWER_MANAGEMENT => Some("DynamicPowerManagement"),
        PARAM_ENABLE_STREAM_MEM_OPS => Some("EnableStreamMemOPs"),
        PARAM_ENABLE_GPU_FIRMWARE => Some("EnableGpuFirmware"),
        _ => None,
    }
}

/// The closed four-field configuration object carried in plan requests, task state, and driver
/// row records. Custom map-only deserialization rejects positional JSON arrays, unknown/banned
/// keys, duplicate keys, wrong types, and out-of-range integers while treating `null` fields as
/// unset.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct NvregParams {
    #[serde(
        rename = "NVreg_EnableResizableBar",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub enable_resizable_bar: Option<u8>,
    #[serde(
        rename = "NVreg_DynamicPowerManagement",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub dynamic_power_management: Option<u8>,
    #[serde(
        rename = "NVreg_EnableStreamMemOPs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub enable_stream_mem_ops: Option<u8>,
    #[serde(
        rename = "NVreg_EnableGpuFirmware",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub enable_gpu_firmware: Option<u8>,
}

impl<'de> Deserialize<'de> for NvregParams {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct NvregParamsVisitor;

        impl<'de> serde::de::Visitor<'de> for NvregParamsVisitor {
            type Value = NvregParams;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("a JSON object of whitelisted NVreg parameters")
            }

            fn visit_map<M>(self, mut map: M) -> Result<Self::Value, M::Error>
            where
                M: serde::de::MapAccess<'de>,
            {
                use serde::de::Error as _;

                let mut out = NvregParams::default();
                let mut seen_rebar = false;
                let mut seen_dpm = false;
                let mut seen_stream = false;
                let mut seen_firmware = false;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        PARAM_ENABLE_RESIZABLE_BAR => {
                            if seen_rebar {
                                return Err(M::Error::duplicate_field(PARAM_ENABLE_RESIZABLE_BAR));
                            }
                            seen_rebar = true;
                            let value: Option<u8> = map.next_value()?;
                            if let Some(v) = value {
                                if !param_value_ok(PARAM_ENABLE_RESIZABLE_BAR, v) {
                                    return Err(M::Error::custom(format!(
                                        "out-of-range NVreg parameter {PARAM_ENABLE_RESIZABLE_BAR}={v}"
                                    )));
                                }
                            }
                            out.enable_resizable_bar = value;
                        }
                        PARAM_DYNAMIC_POWER_MANAGEMENT => {
                            if seen_dpm {
                                return Err(M::Error::duplicate_field(
                                    PARAM_DYNAMIC_POWER_MANAGEMENT,
                                ));
                            }
                            seen_dpm = true;
                            let value: Option<u8> = map.next_value()?;
                            if let Some(v) = value {
                                if !param_value_ok(PARAM_DYNAMIC_POWER_MANAGEMENT, v) {
                                    return Err(M::Error::custom(format!(
                                        "out-of-range NVreg parameter {PARAM_DYNAMIC_POWER_MANAGEMENT}={v}"
                                    )));
                                }
                            }
                            out.dynamic_power_management = value;
                        }
                        PARAM_ENABLE_STREAM_MEM_OPS => {
                            if seen_stream {
                                return Err(M::Error::duplicate_field(PARAM_ENABLE_STREAM_MEM_OPS));
                            }
                            seen_stream = true;
                            let value: Option<u8> = map.next_value()?;
                            if let Some(v) = value {
                                if !param_value_ok(PARAM_ENABLE_STREAM_MEM_OPS, v) {
                                    return Err(M::Error::custom(format!(
                                        "out-of-range NVreg parameter {PARAM_ENABLE_STREAM_MEM_OPS}={v}"
                                    )));
                                }
                            }
                            out.enable_stream_mem_ops = value;
                        }
                        PARAM_ENABLE_GPU_FIRMWARE => {
                            if seen_firmware {
                                return Err(M::Error::duplicate_field(PARAM_ENABLE_GPU_FIRMWARE));
                            }
                            seen_firmware = true;
                            let value: Option<u8> = map.next_value()?;
                            if let Some(v) = value {
                                if !param_value_ok(PARAM_ENABLE_GPU_FIRMWARE, v) {
                                    return Err(M::Error::custom(format!(
                                        "out-of-range NVreg parameter {PARAM_ENABLE_GPU_FIRMWARE}={v}"
                                    )));
                                }
                            }
                            out.enable_gpu_firmware = value;
                        }
                        other => {
                            if is_banned_param_name(other) {
                                return Err(M::Error::custom(format!(
                                    "disallowed NVreg parameter {other}"
                                )));
                            }
                            return Err(M::Error::unknown_field(other, &ALLOWED_PARAMS));
                        }
                    }
                }

                Ok(out)
            }
        }

        deserializer.deserialize_map(NvregParamsVisitor)
    }
}

impl NvregParams {
    pub fn is_empty(&self) -> bool {
        self.enable_resizable_bar.is_none()
            && self.dynamic_power_management.is_none()
            && self.enable_stream_mem_ops.is_none()
            && self.enable_gpu_firmware.is_none()
    }

    pub fn validate(&self) -> Result<(), String> {
        for (name, value) in self.entries() {
            if !is_allowed_param_name(name) || is_banned_param_name(name) {
                return Err(format!("disallowed NVreg parameter {name}"));
            }
            if !param_value_ok(name, value) {
                return Err(format!("out-of-range NVreg parameter {name}={value}"));
            }
        }
        Ok(())
    }

    /// Configured `(name, value)` pairs in canonical order.
    pub fn entries(&self) -> Vec<(&'static str, u8)> {
        let mut out = Vec::new();
        if let Some(v) = self.enable_resizable_bar {
            out.push((PARAM_ENABLE_RESIZABLE_BAR, v));
        }
        if let Some(v) = self.dynamic_power_management {
            out.push((PARAM_DYNAMIC_POWER_MANAGEMENT, v));
        }
        if let Some(v) = self.enable_stream_mem_ops {
            out.push((PARAM_ENABLE_STREAM_MEM_OPS, v));
        }
        if let Some(v) = self.enable_gpu_firmware {
            out.push((PARAM_ENABLE_GPU_FIRMWARE, v));
        }
        out
    }

    /// Canonical `key=value, ...` summary for confirmation notices.
    pub fn summary(&self) -> String {
        self.entries()
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Deterministic contents of `/usr/lib/modprobe.d/nvm-nvreg.conf`.
///
/// Only literal whitelisted `NVreg_*=<digit>` assignments are emitted under `options nvidia`;
/// `softdep` lines are never emitted so `/etc/modprobe.d/nvidia.conf` stays intact.
pub fn conf_file(params: &NvregParams) -> String {
    let args = params
        .entries()
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "# Written by truenas-nvidia-driver-manager: NVreg module parameters\n\
         options nvidia {args}\n"
    )
}

/// Strict fail-closed parser for `/usr/lib/modprobe.d/nvm-nvreg.conf`.
///
/// Accepts comment/blank lines and exactly one `options nvidia <k>=<v>...` line carrying only
/// distinct whitelisted parameters within their legal integer domains.
pub fn parse_conf(text: &str) -> Option<NvregParams> {
    let mut options_line: Option<&str> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if options_line.is_some() {
            return None;
        }
        let rest = line.strip_prefix("options ")?.trim_start();
        let rest = rest.strip_prefix("nvidia")?;
        if !rest.starts_with(char::is_whitespace) {
            return None;
        }
        options_line = Some(rest.trim());
    }
    let rest = options_line?;
    let mut seen = BTreeSet::new();
    let mut params = NvregParams::default();
    for token in rest.split_whitespace() {
        let (name, raw_val) = token.split_once('=')?;
        if !is_allowed_param_name(name) || is_banned_param_name(name) || !seen.insert(name) {
            return None;
        }
        if raw_val.is_empty() || !raw_val.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let value = raw_val.parse::<u8>().ok()?;
        if !param_value_ok(name, value) {
            return None;
        }
        match name {
            PARAM_ENABLE_RESIZABLE_BAR => params.enable_resizable_bar = Some(value),
            PARAM_DYNAMIC_POWER_MANAGEMENT => params.dynamic_power_management = Some(value),
            PARAM_ENABLE_STREAM_MEM_OPS => params.enable_stream_mem_ops = Some(value),
            PARAM_ENABLE_GPU_FIRMWARE => params.enable_gpu_firmware = Some(value),
            _ => return None,
        }
    }
    (!params.is_empty()).then_some(params)
}

fn canonical_target_proc_key(key: &str) -> Option<&'static str> {
    match key {
        "EnableResizableBar" => Some("EnableResizableBar"),
        "DynamicPowerManagement" => Some("DynamicPowerManagement"),
        "EnableStreamMemOPs" => Some("EnableStreamMemOPs"),
        "EnableGpuFirmware" => Some("EnableGpuFirmware"),
        _ => None,
    }
}

fn parse_strict_u32(raw: &str) -> Option<u32> {
    if raw.is_empty()
        || (raw.len() > 1 && raw.starts_with('0'))
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    raw.parse::<u32>().ok()
}

/// Strictly parse `/proc/driver/nvidia/params` line by line into target parameter values.
///
/// Each line must follow `<Key>: <Value>`. Unrelated integer and quoted-string entries are safely
/// ignored. Returns `None` if any line lacks a valid `<Key>: <Value>` structure; duplicate or
/// malformed target keys are stored as `None` so callers fail closed.
pub fn parse_proc_params(text: &str) -> Option<BTreeMap<&'static str, Option<u32>>> {
    let mut out: BTreeMap<&'static str, Option<u32>> = BTreeMap::new();
    for line in text.lines() {
        let (key, raw_val) = line.split_once(": ")?;
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        if let Some(target) = canonical_target_proc_key(key) {
            match out.entry(target) {
                std::collections::btree_map::Entry::Vacant(slot) => {
                    slot.insert(parse_strict_u32(raw_val));
                }
                std::collections::btree_map::Entry::Occupied(mut slot) => {
                    *slot.get_mut() = None;
                }
            }
        }
    }
    Some(out)
}

/// One parameter checked after driver switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvregCheckItem {
    pub name: String,
    pub expected: u8,
    pub observed: ReadingJson<i64>,
    pub ok: bool,
}

/// Result of verifying all configured `NVreg_*` parameters against `/proc/driver/nvidia/params`
/// after driver switch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NvregCheckRecord {
    pub items: Vec<NvregCheckItem>,
    pub ok: bool,
}

impl NvregCheckRecord {
    pub fn validate(&self) -> Result<(), String> {
        if self.items.is_empty() {
            return Err("nvreg check with no items".into());
        }
        let mut seen = BTreeSet::new();
        for item in &self.items {
            if !is_allowed_param_name(&item.name)
                || is_banned_param_name(&item.name)
                || !seen.insert(item.name.as_str())
            {
                return Err("bad nvreg check parameter".into());
            }
            if !param_value_ok(&item.name, item.expected) {
                return Err("out-of-range nvreg check expectation".into());
            }
            let expected_ok = item.observed.as_value() == Some(&i64::from(item.expected));
            if item.ok != expected_ok {
                return Err("nvreg check item ok does not match observation".into());
            }
        }
        if self.ok != self.items.iter().all(|i| i.ok) {
            return Err("nvreg check ok does not match items".into());
        }
        Ok(())
    }
}

/// Pre-delivery squashfs check for `usr/lib/modprobe.d/nvm-nvreg.conf`.
pub fn check_artifact(ctx: &mut RunCtx, artifact: &Artifact) -> Result<(), BuildFailure> {
    let params = ctx
        .state
        .plan
        .as_ref()
        .map(|p| &p.nvreg)
        .cloned()
        .unwrap_or_default();
    let entries = &artifact.entries;
    if params.is_empty() {
        if let Some(entry) = entries.iter().find(|e| e.path == CONF_MEMBER) {
            return Err(check_failure(
                ctx,
                BUILD_ARTIFACT_NVREG_UNEXPECTED,
                json!({}),
                Some(entry.path.clone()),
            ));
        }
        return Ok(());
    }
    let has_conf = entries
        .iter()
        .any(|e| e.kind == EntryKind::File && e.path == CONF_MEMBER);
    if !has_conf {
        return Err(check_failure(
            ctx,
            BUILD_ARTIFACT_NVREG_FILES,
            json!({}),
            None,
        ));
    }
    let image = ctx.task_dir().join("out").join("nvidia.raw");
    let inspect = ctx.task_dir().join(INSPECT_DIR);
    let _ = ctx.host.remove_dir_all(&inspect);
    let cmd = Cmd::new(At::Host, "unsquashfs", HOST_CMD_TIMEOUT)
        .args(["-no-progress", "-no-xattrs", "-d"])
        .arg(inspect.as_os_str())
        .arg(image.as_os_str())
        .arg(CONF_MEMBER);
    let out = ctx.cmd(&cmd);
    if !out.exit.ok() {
        return Err(check_failure(
            ctx,
            BUILD_ARTIFACT_NVREG_FILES,
            json!({}),
            Some(out.stderr_text()),
        )
        .with_command(cmd.argv(), out.exit));
    }
    let conf_path = inspect.join(CONF_MEMBER);
    if !ctx.host.lstat(&conf_path).is_ok_and(|m| m.is_file()) {
        return Err(check_failure(
            ctx,
            BUILD_ARTIFACT_NVREG_FILES,
            json!({}),
            None,
        ));
    }
    let bytes = ctx.host.read(&conf_path).unwrap_or_default();
    if bytes != conf_file(&params).as_bytes() {
        return Err(check_failure(
            ctx,
            BUILD_ARTIFACT_NVREG_FILES,
            json!({}),
            None,
        ));
    }
    Ok(())
}

enum ProcParamsRead {
    Parsed(BTreeMap<&'static str, Option<u32>>),
    NotLoaded,
    Unknown(&'static str),
}

fn read_proc_params(h: &dyn Host, distinguish_not_loaded: bool) -> ProcParamsRead {
    match h.read(&h.view(Path::new(PROC_PARAMS_PATH))) {
        Ok(bytes) => match std::str::from_utf8(&bytes).ok().and_then(parse_proc_params) {
            Some(map) => ProcParamsRead::Parsed(map),
            None => ProcParamsRead::Unknown(REASON_FORMAT_UNRECOGNIZED),
        },
        Err(e) if distinguish_not_loaded && e.kind() == ErrorKind::NotFound => {
            match h.lstat(&h.view(Path::new(SYSFS_MODULE_DIR))) {
                Err(mod_err) if mod_err.kind() == ErrorKind::NotFound => ProcParamsRead::NotLoaded,
                _ => ProcParamsRead::Unknown(REASON_FILE_MISSING),
            }
        }
        Err(e) => ProcParamsRead::Unknown(crate::log::io_reason_key(&e)),
    }
}

fn lookup_proc_param(read: &ProcParamsRead, name: &str) -> ReadingJson<i64> {
    match read {
        ProcParamsRead::NotLoaded => ReadingJson::NotLoaded { not_loaded: true },
        ProcParamsRead::Unknown(reason) => ReadingJson::unknown(reason),
        ProcParamsRead::Parsed(map) => {
            let Some(short_name) = proc_param_name(name) else {
                return ReadingJson::unknown(REASON_FORMAT_UNRECOGNIZED);
            };
            match map.get(short_name) {
                Some(Some(value)) => ReadingJson::value(i64::from(*value)),
                Some(None) | None => ReadingJson::unknown(REASON_FORMAT_UNRECOGNIZED),
            }
        }
    }
}

/// Verify each configured `NVreg_*` parameter against `/proc/driver/nvidia/params`.
pub fn verify_proc_params(ctx: &RunCtx, expected: &NvregParams) -> NvregCheckRecord {
    let read = read_proc_params(ctx.host.as_ref(), false);
    let mut items = Vec::new();
    for (name, value) in expected.entries() {
        let observed = lookup_proc_param(&read, name);
        let ok = observed.as_value() == Some(&i64::from(value));
        items.push(NvregCheckItem {
            name: name.to_string(),
            expected: value,
            observed,
            ok,
        });
    }
    let ok = !items.is_empty() && items.iter().all(|item| item.ok);
    NvregCheckRecord { items, ok }
}

/// One configured parameter and its live `/proc/driver/nvidia/params` value for the home page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HomeNvregItem {
    pub name: &'static str,
    pub configured: u8,
    pub active: ReadingJson<i64>,
    pub matched: bool,
}

/// Read-only home status when `/usr/lib/modprobe.d/nvm-nvreg.conf` is present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HomeNvregStatus {
    pub items: Vec<HomeNvregItem>,
}

/// Read the merged `nvm-nvreg.conf` and active `/proc/driver/nvidia/params` values for the home
/// page.
pub fn read_home_status(h: &dyn Host) -> Reading<Option<HomeNvregStatus>> {
    let text = match h.read(&h.view(Path::new(CONF_HOST_PATH))) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => return Reading::Unknown(REASON_FORMAT_UNRECOGNIZED),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => return Reading::Value(None),
        Err(e) => return Reading::Unknown(crate::log::io_reason_key(&e)),
    };
    let Some(params) = parse_conf(&text) else {
        return Reading::Unknown(REASON_FORMAT_UNRECOGNIZED);
    };
    let read = read_proc_params(h, true);
    let items = params
        .entries()
        .into_iter()
        .map(|(name, configured)| {
            let active = lookup_proc_param(&read, name);
            let matched = active.as_value() == Some(&i64::from(configured));
            HomeNvregItem {
                name,
                configured,
                active,
                matched,
            }
        })
        .collect();
    Reading::Value(Some(HomeNvregStatus { items }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conf_path_never_triggers_gpu_unlock_artifact_guard() {
        for value in [CONF_FILE_NAME, CONF_MEMBER, CONF_HOST_PATH] {
            assert!(!value.contains("gpu_unlock"), "{value}");
            assert!(!value.contains("gpu-unlock"), "{value}");
        }
    }

    #[test]
    fn whitelist_and_banlist_are_strict_and_disjoint() {
        for name in ALLOWED_PARAMS {
            assert!(is_allowed_param_name(name), "{name}");
            assert!(!is_banned_param_name(name), "{name}");
            let short = proc_param_name(name).expect("proc param short name");
            assert_eq!(canonical_target_proc_key(short), Some(short));
            assert_eq!(name.strip_prefix("NVreg_"), Some(short));
        }
        for name in [
            "NVreg_UsePageAttributeTable",
            "NVreg_TemporaryFilePath",
            "NVreg_RegistryDwords",
            "NVreg_RegistryDwordsPerDevice",
            "NVreg_InitializeSystemMemoryAllocations",
            "NVreg_EnableDbgBreakpoint",
            "NVreg_ModifyDeviceFiles",
            "NVreg_DeviceFileUID",
            "NVreg_DeviceFileGID",
            "NVreg_DeviceFileMode",
            "NVreg_RestrictProfilingToAdminUsers",
            "NVreg_EnableDebuggerInterface",
        ] {
            assert!(!is_allowed_param_name(name), "{name}");
            assert!(is_banned_param_name(name), "{name}");
            let payload = format!(r#"{{"{name}": 0}}"#);
            assert!(
                serde_json::from_str::<NvregParams>(&payload).is_err(),
                "{name} must fail JSON deserialization"
            );
        }
    }

    #[test]
    fn parameter_domain_bounds_are_enforced() {
        for (name, valid, invalid) in [
            (
                PARAM_ENABLE_RESIZABLE_BAR,
                &[0u8, 1][..],
                &[2u8, 3, 255][..],
            ),
            (
                PARAM_DYNAMIC_POWER_MANAGEMENT,
                &[0u8, 1, 2, 3][..],
                &[4u8, 5, 255][..],
            ),
            (PARAM_ENABLE_STREAM_MEM_OPS, &[0u8, 1][..], &[2u8, 255][..]),
            (PARAM_ENABLE_GPU_FIRMWARE, &[0u8, 1][..], &[2u8, 255][..]),
        ] {
            for &v in valid {
                assert!(param_value_ok(name, v), "{name}={v}");
            }
            for &v in invalid {
                assert!(!param_value_ok(name, v), "{name}={v}");
            }
        }
        let mut p = NvregParams {
            enable_resizable_bar: Some(1),
            dynamic_power_management: Some(3),
            enable_stream_mem_ops: Some(0),
            enable_gpu_firmware: Some(0),
        };
        assert!(p.validate().is_ok());
        p.enable_resizable_bar = Some(2);
        assert!(p.validate().is_err());
        p.enable_resizable_bar = Some(1);
        p.dynamic_power_management = Some(4);
        assert!(p.validate().is_err());
        p.dynamic_power_management = Some(2);
        p.enable_stream_mem_ops = Some(2);
        assert!(p.validate().is_err());
        p.enable_stream_mem_ops = Some(1);
        p.enable_gpu_firmware = Some(2);
        assert!(p.validate().is_err());
    }

    #[test]
    fn conf_file_is_deterministic_and_round_trips_strictly() {
        let params = NvregParams {
            enable_resizable_bar: Some(1),
            dynamic_power_management: Some(2),
            enable_stream_mem_ops: Some(1),
            enable_gpu_firmware: Some(0),
        };
        let text = conf_file(&params);
        assert_eq!(
            text,
            "# Written by truenas-nvidia-driver-manager: NVreg module parameters\n\
             options nvidia NVreg_EnableResizableBar=1 NVreg_DynamicPowerManagement=2 NVreg_EnableStreamMemOPs=1 NVreg_EnableGpuFirmware=0\n"
        );
        assert!(!text.contains("softdep"));
        assert!(!text.contains("gpu_unlock"));
        assert!(!text.contains("gpu-unlock"));
        assert_eq!(parse_conf(&text), Some(params));
    }

    #[test]
    fn parse_conf_fails_closed_on_banned_unknown_duplicate_or_extra_directives() {
        for bad in [
            "",
            "# comment only\n",
            "options nvidia\n",
            "options nvidia NVreg_EnableResizableBar=2\n",
            "options nvidia NVreg_DynamicPowerManagement=4\n",
            "options nvidia NVreg_UsePageAttributeTable=1\n",
            "options nvidia NVreg_TemporaryFilePath=/tmp\n",
            "options nvidia NVreg_RegistryDwords=PerfLevelSrc=0x2222\n",
            "options nvidia NVreg_InitializeSystemMemoryAllocations=0\n",
            "options nvidia NVreg_DeviceFileUID=0\n",
            "options nvidia NVreg_EnableResizableBar=1 NVreg_EnableResizableBar=0\n",
            "options nvidia NVreg_EnableResizableBar=1\nsoftdep nvidia pre: other\n",
            "options nvidia_drm modeset=1\n",
            "options nvidia NVreg_EnableResizableBar=1\noptions nvidia NVreg_EnableStreamMemOPs=1\n",
        ] {
            assert_eq!(parse_conf(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn json_deserialization_requires_object_and_preserves_null_bounds_and_banlist() {
        // Positional arrays and non-object JSON values must be rejected.
        for bad in [
            "[1]",
            "[]",
            "[1, 2, 1, null]",
            "null",
            "1",
            "true",
            "\"NVreg_EnableResizableBar\"",
            r#"{"NVreg_EnableResizableBar": 1, "NVreg_EnableResizableBar": 1}"#,
            r#"{"NVreg_EnableResizableBar": 2}"#,
            r#"{"NVreg_DynamicPowerManagement": 4}"#,
            r#"{"NVreg_EnableStreamMemOPs": 2}"#,
            r#"{"NVreg_EnableGpuFirmware": 2}"#,
            r#"{"NVreg_EnableResizableBar": -1}"#,
            r#"{"NVreg_EnableResizableBar": "1"}"#,
            r#"{"NVreg_EnableResizableBar": true}"#,
            r#"{"UnknownKey": 1}"#,
        ] {
            assert!(
                serde_json::from_str::<NvregParams>(bad).is_err(),
                "expected deserialization error for {bad}"
            );
        }

        // Empty object and explicit null fields deserialize cleanly as unset.
        assert_eq!(
            serde_json::from_str::<NvregParams>("{}").unwrap(),
            NvregParams::default()
        );
        assert_eq!(
            serde_json::from_str::<NvregParams>(
                r#"{"NVreg_EnableResizableBar": null, "NVreg_DynamicPowerManagement": 2, "NVreg_EnableStreamMemOPs": null, "NVreg_EnableGpuFirmware": 0}"#
            )
            .unwrap(),
            NvregParams {
                enable_resizable_bar: None,
                dynamic_power_management: Some(2),
                enable_stream_mem_ops: None,
                enable_gpu_firmware: Some(0),
            }
        );
    }

    #[test]
    fn proc_params_parser_handles_realistic_entries_and_fails_closed_on_malformed_or_duplicate() {
        let realistic = "\
ResmanDebugLevel: 4294967295\n\
ModifyDeviceFiles: 1\n\
UsePageAttributeTable: 4294967295\n\
RegistryDwords: \"PerfLevelSrc=0x2222; PowerMizerEnable=0x1\"\n\
RmMsg: \"colon: inside: quotes\"\n\
TemporaryFilePath: \"\"\n\
EnableResizableBar: 1\n\
DynamicPowerManagement: 2\n\
EnableStreamMemOPs: 0\n\
EnableGpuFirmware: 1\n";
        let parsed = parse_proc_params(realistic).expect("realistic proc params");
        assert_eq!(parsed.get("EnableResizableBar"), Some(&Some(1)));
        assert_eq!(parsed.get("DynamicPowerManagement"), Some(&Some(2)));
        assert_eq!(parsed.get("EnableStreamMemOPs"), Some(&Some(0)));
        assert_eq!(parsed.get("EnableGpuFirmware"), Some(&Some(1)));
        assert_eq!(parsed.len(), 4);

        // Duplicate identical and duplicate conflicting target keys both yield None.
        let dup_same = parse_proc_params("EnableResizableBar: 1\nEnableResizableBar: 1\n").unwrap();
        assert_eq!(dup_same.get("EnableResizableBar"), Some(&None));
        let dup_conflict =
            parse_proc_params("EnableResizableBar: 1\nEnableResizableBar: 0\n").unwrap();
        assert_eq!(dup_conflict.get("EnableResizableBar"), Some(&None));

        // Non-u32 target values yield None on that target key.
        for bad_val in [
            "",
            "-1",
            "+1",
            "01",
            "yes",
            "\"1\"",
            "1 ",
            " 1",
            "4294967296",
            "0x1",
        ] {
            let line = format!("EnableResizableBar: {bad_val}\n");
            let parsed = parse_proc_params(&line).unwrap();
            assert_eq!(
                parsed.get("EnableResizableBar"),
                Some(&None),
                "bad_val={bad_val:?}"
            );
        }

        // Structurally malformed lines fail the entire file parse.
        for bad_file in [
            "EnableResizableBar=1\n",
            "EnableResizableBar:1\n",
            " EnableResizableBar: 1\n",
            "EnableResizableBar : 1\n",
            "garbage\n",
            "EnableResizableBar: 1\n\nDynamicPowerManagement: 2\n",
        ] {
            assert!(
                parse_proc_params(bad_file).is_none(),
                "bad_file={bad_file:?}"
            );
        }
    }

    #[test]
    fn check_record_validation_enforces_whitelist_bounds_and_consistency() {
        let mut rec = NvregCheckRecord {
            items: vec![NvregCheckItem {
                name: PARAM_ENABLE_RESIZABLE_BAR.into(),
                expected: 1,
                observed: ReadingJson::value(1),
                ok: true,
            }],
            ok: true,
        };
        assert!(rec.validate().is_ok());

        let mut bad = rec.clone();
        bad.ok = false;
        assert!(bad.validate().is_err());

        let mut mismatch_ok = rec.clone();
        mismatch_ok.items[0].observed = ReadingJson::value(0);
        assert!(mismatch_ok.validate().is_err());
        mismatch_ok.items[0].ok = false;
        mismatch_ok.ok = false;
        assert!(mismatch_ok.validate().is_ok());

        rec.items[0].name = "NVreg_TemporaryFilePath".into();
        assert!(rec.validate().is_err());
    }
}
