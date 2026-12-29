//! The post-update check.

use serde_json::json;

use crate::codes::*;
use crate::facts::{self, Reading};
use crate::gpu_unlock::resolve;
use crate::host::{At, Cmd};
use crate::runner::RunCtx;
use crate::task_state::{CheckRecord, LoadOrderRecord, Pass, ReadingJson, ReasonValue};

/// The TrueNAS file that isolates GPUs for virtual machines when the list is not empty.
const NVIDIA_CONF_PATH: &str = "/etc/modprobe.d/nvidia.conf";

pub type RefreshReadings = (
    Reading<u64>,
    Reading<u64>,
    Option<ReasonValue>,
    Option<ReasonValue>,
    bool,
);

/// One strict `/usr` status reading. The optional reason preserves the
/// command's exit details when the reading failed before parsing.
fn sysext_status(ctx: &RunCtx) -> (Reading<facts::SysextUsr>, Option<ReasonValue>) {
    // The argv is shared with the ctx-free readers in `facts`, so both
    // paths ask the host exactly the same question.
    let cmd = facts::sysext_status_cmd(HOST_CMD_TIMEOUT);
    let out = ctx.cmd(&cmd);
    if !out.exit.ok() {
        let (key, params) = out.exit.reason_parts(HOST_CMD_TIMEOUT);
        return (Reading::Unknown(key), Some(ReasonValue::new(key, params)));
    }
    let reading = match facts::parse_sysext_status(&out.stdout_text()) {
        Ok(status) => Reading::Value(status),
        Err(_) => Reading::Unknown(REASON_FORMAT_UNRECOGNIZED),
    };
    (reading, None)
}

/// the merge time of the `/usr` nvidia extension. A row with other extensions or no merge
/// does not supply a nvidia SINCE value.
pub fn sysext_since(ctx: &RunCtx) -> (Reading<u64>, Option<ReasonValue>) {
    let (status, reason) = sysext_status(ctx);
    let since = match status {
        Reading::Value(facts::SysextUsr::Nvidia(since)) => Reading::Value(since),
        Reading::Value(_) => Reading::Unknown(REASON_FORMAT_UNRECOGNIZED),
        Reading::Unknown(key) => Reading::Unknown(key),
    };
    (since, reason)
}

/// The intermediate confirmation requires exactly `"none"` and `since:null`
/// on the unique `/usr` row. An unreadable or malformed status remains UNKNOWN.
pub fn sysext_unmerged(ctx: &RunCtx) -> Reading<bool> {
    sysext_status(ctx)
        .0
        .map(|status| status == facts::SysextUsr::Unmerged)
}

/// the user-space driver version.
pub fn nvidia_smi_version(ctx: &RunCtx) -> (Reading<String>, Option<ReasonValue>) {
    let cmd = facts::nvidia_smi_version_cmd(HOST_CMD_TIMEOUT);
    let out = ctx.cmd(&cmd);
    if !out.exit.ok() {
        let (key, params) = out.exit.reason_parts(HOST_CMD_TIMEOUT);
        return (Reading::Unknown(key), Some(ReasonValue::new(key, params)));
    }
    let reading = match facts::parse_smi_versions(&out.stdout_text()) {
        Some(v) => Reading::Value(v),
        None => Reading::Unknown(REASON_FORMAT_UNRECOGNIZED),
    };
    (reading, None)
}

/// Names and PCI addresses are diagnostic facts, separate from the version check.
fn nvidia_smi_gpus(ctx: &RunCtx) -> ReadingJson<Vec<crate::task_state::ObservedGpu>> {
    let cmd = crate::host::Cmd::new(crate::host::At::Host, "nvidia-smi", HOST_CMD_TIMEOUT)
        .arg("--query-gpu=name,pci.bus_id")
        .arg("--format=csv,noheader");
    let out = ctx.cmd(&cmd);
    if !out.exit.ok() {
        return ReadingJson::Unknown {
            unknown: command_reason(HOST_CMD_TIMEOUT, &out),
        };
    }
    match parse_smi_gpus(&out.stdout_text()) {
        Some(gpus) => ReadingJson::value(gpus),
        None => ReadingJson::unknown(REASON_FORMAT_UNRECOGNIZED),
    }
}

fn parse_smi_gpus(text: &str) -> Option<Vec<crate::task_state::ObservedGpu>> {
    let gpus: Option<Vec<_>> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            // Split from the right: a model name may itself contain a comma.
            let (name, pci) = line.rsplit_once(',')?;
            let (name, pci) = (name.trim(), pci.trim());
            let parts: Vec<_> = pci.split([':', '.']).collect();
            if name.is_empty()
                || parts.len() != 4
                || !matches!(parts[0].len(), 4 | 8)
                || parts[1].len() != 2
                || parts[2].len() != 2
                || parts[3].len() != 1
                || !parts
                    .iter()
                    .all(|p| p.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return None;
            }
            Some(crate::task_state::ObservedGpu {
                name: name.to_string(),
                pci_address: pci.to_string(),
            })
        })
        .collect();
    gpus.filter(|gpus| !gpus.is_empty())
}

/// The command-failure reason of as a stored `{key, params}` value.
fn command_reason(timeout: std::time::Duration, out: &crate::host::Output) -> ReasonValue {
    out.exit.reason_value(timeout)
}

/// the version in `/proc/driver/nvidia/version`.
pub fn proc_version(ctx: &RunCtx) -> Reading<String> {
    match ctx.host.read(std::path::Path::new(NVRM_VERSION_PATH)) {
        Ok(bytes) => match facts::parse_nvrm_version(&String::from_utf8_lossy(&bytes)) {
            Some(v) => Reading::Value(v.version.text().to_string()),
            None => Reading::Unknown(REASON_FORMAT_UNRECOGNIZED),
        },
        Err(e) => Reading::Unknown(crate::log::io_reason_key(&e)),
    }
}

fn reading_json<T: Clone>(reading: &Reading<T>, reason: &Option<ReasonValue>) -> ReadingJson<T> {
    match reading {
        Reading::Value(v) => ReadingJson::value(v.clone()),
        Reading::Unknown(r) => match reason {
            Some(reason) => ReadingJson::Unknown {
                unknown: reason.clone(),
            },
            None => ReadingJson::unknown(r),
        },
    }
}

/// The load order the next boot will use: what `modprobe --show-depends nvidia` lists with the
/// merged rules, and whether the host isolates GPUs.
fn load_order(ctx: &RunCtx) -> LoadOrderRecord {
    let cmd = Cmd::new(At::Host, "modprobe", HOST_CMD_TIMEOUT).args(["--show-depends", "nvidia"]);
    let out = ctx.cmd(&cmd);
    let listed = out.exit.ok();
    let show_depends = if listed {
        ReadingJson::value(super::tail_lines(&out.stdout))
    } else {
        ReadingJson::Unknown {
            unknown: command_reason(HOST_CMD_TIMEOUT, &out),
        }
    };
    let steps = resolve::parse(&out.stdout_text()).filter(|_| listed);
    let nvidia_conf = match ctx.host.read(std::path::Path::new(NVIDIA_CONF_PATH)) {
        Ok(_) => ReadingJson::value(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => ReadingJson::value(false),
        Err(e) => ReadingJson::unknown(crate::log::io_reason_key(&e)),
    };
    let targets = ctx
        .state
        .plan
        .as_ref()
        .map_or(Vec::new(), |p| p.gpu_unlock_targets.clone());
    let judged = resolve::judge(steps.as_deref(), nvidia_conf.as_value().copied(), &targets);
    let record = LoadOrderRecord {
        show_depends,
        nvidia_conf,
        vfio_pci_first: judged.vfio_pci_first,
        gpu_unlock_before_nvidia: judged.gpu_unlock_before_nvidia,
    };
    ctx.log(LogKey::UnlockLoadOrder, json!(record));
    record
}

/// Run the items of the check and return one record; an update whose image carries the
/// unlock rule has the load-order item too, and `vfio-pci` coming first is part of passing.
/// `since_*_reason` carry the command-failure reason when the corresponding merge-time
/// reading came from a failed command.
pub fn check(
    ctx: &mut RunCtx,
    pass: Pass,
    readings: RefreshReadings,
    expected: &str,
    unlock_rule: bool,
) -> CheckRecord {
    let (since_before, since_after, since_before_reason, since_after_reason, unmerge_confirmed) =
        readings;
    let refresh_ok = match (&since_before, &since_after) {
        (Reading::Value(a), Reading::Value(b)) => unmerge_confirmed && a != b,
        _ => false,
    };
    let (smi, smi_reason) = nvidia_smi_version(ctx);
    let proc = proc_version(ctx);
    ctx.state.nvidia_smi_gpus = Some(nvidia_smi_gpus(ctx));
    let version_ok = smi.value().map(|v| v == expected).unwrap_or(false)
        && proc.value().map(|v| v == expected).unwrap_or(false);
    let order = unlock_rule.then(|| load_order(ctx));
    let nvreg = if pass == Pass::Update {
        ctx.state
            .plan
            .as_ref()
            .filter(|plan| !plan.nvreg.is_empty())
            .map(|plan| crate::nvreg::verify_proc_params(ctx, &plan.nvreg))
    } else {
        None
    };
    let record = CheckRecord {
        pass,
        since_before: reading_json(&since_before, &since_before_reason),
        since_after: reading_json(&since_after, &since_after_reason),
        refresh_ok,
        nvidia_smi: reading_json(&smi, &smi_reason),
        proc_version: reading_json(&proc, &None),
        expected: expected.to_string(),
        version_ok,
        passed: refresh_ok
            && version_ok
            && order.as_ref().is_none_or(|o| o.vfio_pci_first)
            && nvreg.as_ref().is_none_or(|n| n.ok),
        load_order: order,
        nvreg,
    };
    // One line per check item, each carrying the readings its `check.reason` sentence needs.
    // The `pass` is visible from the surrounding lines and is not part of either line.
    ctx.log(
        LogKey::CheckItem,
        json!({
            "check_item": "refresh",
            "passed": refresh_ok,
            "since_before": record.since_before.clone(),
            "since_after": record.since_after.clone(),
        }),
    );
    ctx.log(
        LogKey::CheckItem,
        json!({
            "check_item": "version",
            "passed": version_ok,
            "nvidia_smi": record.nvidia_smi.clone(),
            "proc_version": record.proc_version.clone(),
            "expected": record.expected.clone(),
        }),
    );
    if let Some(ref nvreg) = record.nvreg {
        ctx.log(
            LogKey::CheckItem,
            json!({
                "check_item": "nvreg",
                "passed": nvreg.ok,
                "items": nvreg.items.clone(),
            }),
        );
    }
    record
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_json_shapes() {
        let v = reading_json(&Reading::Value(5u64), &None);
        assert!(matches!(v, ReadingJson::Value { .. }));
        let v = reading_json(&Reading::Unknown::<u64>(REASON_IO_ERROR), &None);
        assert!(matches!(v, ReadingJson::Unknown { .. }));
        let v = reading_json(
            &Reading::Unknown::<u64>(REASON_TIMED_OUT),
            &Some(ReasonValue::new(REASON_TIMED_OUT, json!({"seconds": 180}))),
        );
        assert!(matches!(v, ReadingJson::Unknown { .. }));
    }

    #[test]
    fn gpu_diagnostic_requires_names_and_valid_pci_addresses() {
        for text in [
            "",
            "\n",
            "No devices were found",
            "GPU, not-a-pci-address",
            ", 0000:01:00.0",
            "GPU, 0000:01:00.0\nbroken",
        ] {
            assert_eq!(parse_smi_gpus(text), None, "{text}");
        }
        let gpus =
            parse_smi_gpus("GPU, Special Edition, 00000000:01:00.0\nOther GPU, 0000:02:00.0\n")
                .unwrap();
        assert_eq!(gpus[0].name, "GPU, Special Edition");
        assert_eq!(gpus[1].pci_address, "0000:02:00.0");
    }
}
