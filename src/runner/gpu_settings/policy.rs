//! Declarative per-GPU headless policy persistence, application, reset, and startup hook.

use std::collections::BTreeMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use serde_json::json;

use super::reading::{self, Exec, LiveGpuCapabilities, QueryError};
use crate::codes::{Event, GPU_POLICY_STARTUP_TIMEOUT, HOST_QUERY_TIMEOUT, REASON_TIMED_OUT};
use crate::host::Host;
use crate::store::{self, JsonRead, Paths, Validate};
use crate::task_state::gpu_settings::{
    power_milliwatts, ClockRange, GpuPolicyApplyResult, GpuPolicyEntry, GpuPolicyFile,
    PolicyActionStatus, PolicyControlResult,
};

pub fn load(h: &dyn Host, p: &Paths) -> JsonRead<GpuPolicyFile> {
    store::read_json_recovering(h, &p.gpu_policy())
}

pub fn save(h: &dyn Host, p: &Paths, policy: &GpuPolicyFile) -> io::Result<()> {
    let mut cleaned = policy.clone();
    cleaned.prune_empty();
    cleaned
        .validate()
        .map_err(|msg| io::Error::new(io::ErrorKind::InvalidInput, msg))?;
    let mut bytes = serde_json::to_vec_pretty(&cleaned)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    store::write_atomic(h, &p.gpu_policy(), &bytes, 0o644)
}

pub fn apply_targets(
    exec: Exec<'_>,
    targets: &BTreeMap<String, GpuPolicyEntry>,
) -> Vec<GpuPolicyApplyResult> {
    apply_targets_with_live(exec, targets).0
}

pub fn apply_targets_with_live(
    exec: Exec<'_>,
    targets: &BTreeMap<String, GpuPolicyEntry>,
) -> (
    Vec<GpuPolicyApplyResult>,
    Result<Vec<LiveGpuCapabilities>, QueryError>,
) {
    let live = reading::query_capabilities(exec);
    let active_targets: Vec<(&String, &GpuPolicyEntry)> = targets
        .iter()
        .filter(|(_, entry)| !entry.is_empty())
        .collect();
    if active_targets.is_empty() {
        return (Vec::new(), live);
    }

    let mut rows: Vec<(bool, GpuPolicyApplyResult)> = active_targets
        .iter()
        .map(|(bus, entry)| {
            let now = match &live {
                Ok(gpus) => gpus
                    .iter()
                    .find(|g| g.pci_bus_id == **bus)
                    .ok_or("gpu_not_found"),
                Err(err) => Err(err.as_setting_reason()),
            };
            let mut attempted = false;
            // Apply persistence mode first so idle GPUs retain power and clock settings across
            // subsequent nvidia-smi invocations.
            let persistence_mode =
                apply_persistence(exec, bus, entry.persistence_mode, now, &mut attempted);
            let power_limit = apply_power(
                exec,
                bus,
                entry.power_limit_watts.as_deref(),
                now,
                &mut attempted,
            );
            let gpu_locked_clocks = apply_clock(
                exec,
                bus,
                entry.gpu_locked_clocks_mhz,
                now,
                ClockKind::Graphics,
                &mut attempted,
            );
            let memory_locked_clocks = apply_clock(
                exec,
                bus,
                entry.memory_locked_clocks_mhz,
                now,
                ClockKind::Memory,
                &mut attempted,
            );
            (
                attempted,
                GpuPolicyApplyResult {
                    pci_bus_id: (*bus).clone(),
                    persistence_mode,
                    power_limit,
                    gpu_locked_clocks,
                    memory_locked_clocks,
                },
            )
        })
        .collect();

    if rows.iter().any(|(attempted, _)| *attempted) && !exec.is_cancelled() {
        let readback = reading::query_capabilities(exec);
        for ((bus, entry), (attempted, result)) in active_targets.iter().zip(rows.iter_mut()) {
            if !*attempted {
                continue;
            }
            let after = match &readback {
                Ok(gpus) => gpus
                    .iter()
                    .find(|g| g.pci_bus_id == **bus)
                    .ok_or("gpu_not_found"),
                Err(err) => Err(err.as_setting_reason()),
            };
            if let Some(target_pm) = entry.persistence_mode {
                verify_authoritative(
                    &mut result.persistence_mode,
                    after.map(|g| g.persistence_mode.map(|v| v == target_pm)),
                );
            }
            if let Some(target_pl) = entry.power_limit_watts.as_deref() {
                verify_authoritative(
                    &mut result.power_limit,
                    after.map(|g| {
                        g.power_limit_watts.as_deref().map(|cur| {
                            power_milliwatts(cur).is_some()
                                && power_milliwatts(cur) == power_milliwatts(target_pl)
                        })
                    }),
                );
            }
            if let Some(range) = entry.gpu_locked_clocks_mhz {
                verify_clock_lock(
                    &mut result.gpu_locked_clocks,
                    after.map(|g| {
                        g.current_graphics_clock_mhz
                            .map(|cur| range.min <= cur && cur <= range.max)
                    }),
                );
            }
            if let Some(range) = entry.memory_locked_clocks_mhz {
                verify_clock_lock(
                    &mut result.memory_locked_clocks,
                    after.map(|g| {
                        g.current_memory_clock_mhz
                            .map(|cur| range.min <= cur && cur <= range.max)
                    }),
                );
            }
        }
        return (rows.into_iter().map(|(_, r)| r).collect(), readback);
    }

    (rows.into_iter().map(|(_, r)| r).collect(), live)
}

pub struct ResetOutcome {
    pub results: Vec<GpuPolicyApplyResult>,
    pub live: Result<Vec<LiveGpuCapabilities>, QueryError>,
    /// Populated when resetting all GPUs (`only_bus == None`) and the initial GPU inventory
    /// query failed so no per-GPU reset could be enumerated or attempted.
    pub inventory_error: Option<QueryError>,
}

pub fn reset_gpus(exec: Exec<'_>, only_bus: Option<&str>) -> ResetOutcome {
    let live = reading::query_capabilities(exec);
    let buses: Vec<String> = match (only_bus, &live) {
        (Some(bus), _) => vec![bus.to_string()],
        (None, Ok(gpus)) => {
            let mut list: Vec<String> = gpus.iter().map(|g| g.pci_bus_id.clone()).collect();
            list.sort();
            list
        }
        (None, Err(err)) => {
            let err = *err;
            return ResetOutcome {
                results: Vec::new(),
                live,
                inventory_error: Some(err),
            };
        }
    };
    if buses.is_empty() {
        return ResetOutcome {
            results: Vec::new(),
            live,
            inventory_error: None,
        };
    }

    let mut targets_defaults: Vec<Option<String>> = Vec::with_capacity(buses.len());
    let mut rows: Vec<(bool, GpuPolicyApplyResult)> = buses
        .iter()
        .map(|bus| {
            let now = match &live {
                Ok(gpus) => gpus
                    .iter()
                    .find(|g| g.pci_bus_id == *bus)
                    .ok_or("gpu_not_found"),
                Err(err) => Err(err.as_setting_reason()),
            };
            targets_defaults.push(now.ok().and_then(|g| g.default_power_limit_watts.clone()));
            let mut attempted = false;
            // Reset clocks and power before disabling persistence mode.
            let gpu_locked_clocks =
                reset_clock(exec, bus, now, ClockKind::Graphics, &mut attempted);
            let memory_locked_clocks =
                reset_clock(exec, bus, now, ClockKind::Memory, &mut attempted);
            let power_limit = reset_power(exec, bus, now, &mut attempted);
            let persistence_mode = reset_persistence(exec, bus, now, &mut attempted);
            (
                attempted,
                GpuPolicyApplyResult {
                    pci_bus_id: bus.clone(),
                    persistence_mode,
                    power_limit,
                    gpu_locked_clocks,
                    memory_locked_clocks,
                },
            )
        })
        .collect();

    if rows.iter().any(|(attempted, _)| *attempted) && !exec.is_cancelled() {
        let readback = reading::query_capabilities(exec);
        for ((bus, default_pl), (attempted, result)) in buses
            .iter()
            .zip(targets_defaults.iter())
            .zip(rows.iter_mut())
        {
            if !*attempted {
                continue;
            }
            let after = match &readback {
                Ok(gpus) => gpus
                    .iter()
                    .find(|g| g.pci_bus_id == *bus)
                    .ok_or("gpu_not_found"),
                Err(err) => Err(err.as_setting_reason()),
            };
            verify_clock_reset(
                &mut result.gpu_locked_clocks,
                after.map(|g| g.current_graphics_clock_mhz.is_some()),
            );
            verify_clock_reset(
                &mut result.memory_locked_clocks,
                after.map(|g| g.current_memory_clock_mhz.is_some()),
            );
            if let Some(default_watts) = default_pl.as_deref() {
                verify_reset_authoritative(
                    &mut result.power_limit,
                    after.map(|g| {
                        g.power_limit_watts.as_deref().map(|cur| {
                            power_milliwatts(cur).is_some()
                                && power_milliwatts(cur) == power_milliwatts(default_watts)
                        })
                    }),
                );
            }
            verify_reset_authoritative(
                &mut result.persistence_mode,
                after.map(|g| g.persistence_mode.map(|v| !v)),
            );
        }
        return ResetOutcome {
            results: rows.into_iter().map(|(_, r)| r).collect(),
            live: readback,
            inventory_error: None,
        };
    }

    ResetOutcome {
        results: rows.into_iter().map(|(_, r)| r).collect(),
        live,
        inventory_error: None,
    }
}

/// Apply the persisted policy once during container startup without ever aborting `web::serve`.
/// Checks cooperative cancellation (`cancel`) and `deadline` before every host command so no
/// detached command can run once the startup timeout expires or HTTP listening starts.
pub fn apply_at_startup(
    h: &dyn Host,
    p: &Paths,
    pid_host_ok: bool,
    task_active: bool,
    cancel: &AtomicBool,
    deadline: Instant,
) {
    if !pid_host_ok || cancel.load(Ordering::Acquire) {
        return;
    }
    let read = load(h, p);
    let policy = match read {
        JsonRead::Missing => return,
        JsonRead::Ok(policy) => {
            if policy.is_empty() {
                return;
            }
            policy
        }
        other => {
            if cancel.swap(true, Ordering::AcqRel) {
                return;
            }
            let reason_key = store::state_read_error_key(&other).unwrap_or("io_error");
            crate::log::error_json(
                Event::GpuPolicyUnreadable,
                &[(
                    "reason",
                    crate::log::reason_object(
                        &format!("state_read_error.reason.{reason_key}"),
                        json!({}),
                        None,
                    ),
                )],
            );
            return;
        }
    };
    if task_active {
        if cancel.swap(true, Ordering::AcqRel) {
            return;
        }
        crate::log::info_json(
            Event::GpuPolicySkipped,
            &[("reason", json!("task_running"))],
        );
        return;
    }
    let exec = Exec::BoundedHost {
        host: h,
        max_timeout: HOST_QUERY_TIMEOUT,
        cancel,
        deadline,
    };
    let results = apply_targets(exec, &policy.gpus);
    if cancel.swap(true, Ordering::AcqRel) {
        return;
    }
    if h.now() >= deadline {
        crate::log::error_json(
            Event::GpuPolicyApplyFailed,
            &[(
                "reason",
                crate::log::reason_object(
                    REASON_TIMED_OUT,
                    json!({"seconds": GPU_POLICY_STARTUP_TIMEOUT.as_secs()}),
                    None,
                ),
            )],
        );
        return;
    }
    let any_failed = results.iter().any(GpuPolicyApplyResult::has_failure);
    if any_failed {
        crate::log::error_json(
            Event::GpuPolicyApplyFailed,
            &[
                (
                    "reason",
                    crate::log::reason_object("gpu_policy.apply_failed", json!({}), None),
                ),
                ("results", json!(results)),
            ],
        );
    } else {
        crate::log::info_json(Event::GpuPolicyApplied, &[("results", json!(results))]);
    }
}

#[derive(Clone, Copy)]
enum ClockKind {
    Graphics,
    Memory,
}

fn apply_persistence(
    exec: Exec<'_>,
    bus: &str,
    target: Option<bool>,
    now: Result<&LiveGpuCapabilities, &str>,
    attempted: &mut bool,
) -> PolicyControlResult {
    let Some(target) = target else {
        return PolicyControlResult::new(PolicyActionStatus::NotNeeded);
    };
    match now.map(|g| g.persistence_mode) {
        Err(reason) => PolicyControlResult::failed(reason),
        Ok(None) => PolicyControlResult::failed("value_unreadable"),
        Ok(Some(cur)) if cur == target => {
            PolicyControlResult::new(PolicyActionStatus::AlreadyMatched)
        }
        Ok(Some(_)) => {
            *attempted = true;
            let arg = if target { "1" } else { "0" };
            if exec.nvidia_smi(&["-i", bus, "-pm", arg]).exit.ok() {
                PolicyControlResult::new(PolicyActionStatus::Applied)
            } else {
                PolicyControlResult::failed("command_failed")
            }
        }
    }
}

fn apply_power(
    exec: Exec<'_>,
    bus: &str,
    target: Option<&str>,
    now: Result<&LiveGpuCapabilities, &str>,
    attempted: &mut bool,
) -> PolicyControlResult {
    let Some(target) = target else {
        return PolicyControlResult::new(PolicyActionStatus::NotNeeded);
    };
    let gpu = match now {
        Ok(gpu) => gpu,
        Err(reason) => return PolicyControlResult::failed(reason),
    };
    let Some(cur) = gpu.power_limit_watts.as_deref() else {
        return PolicyControlResult::failed("value_unreadable");
    };
    if power_milliwatts(cur).is_some() && power_milliwatts(cur) == power_milliwatts(target) {
        return PolicyControlResult::new(PolicyActionStatus::AlreadyMatched);
    }
    if !gpu.power_in_range(target) {
        return PolicyControlResult::failed("value_out_of_range");
    }
    *attempted = true;
    if exec.nvidia_smi(&["-i", bus, "-pl", target]).exit.ok() {
        PolicyControlResult::new(PolicyActionStatus::Applied)
    } else {
        PolicyControlResult::failed("command_failed")
    }
}

fn apply_clock(
    exec: Exec<'_>,
    bus: &str,
    range: Option<ClockRange>,
    now: Result<&LiveGpuCapabilities, &str>,
    kind: ClockKind,
    attempted: &mut bool,
) -> PolicyControlResult {
    let Some(range) = range else {
        return PolicyControlResult::new(PolicyActionStatus::NotNeeded);
    };
    let gpu = match now {
        Ok(gpu) => gpu,
        Err(reason) => return PolicyControlResult::failed(reason),
    };
    let supported = match kind {
        ClockKind::Graphics => gpu.gpu_clocks_supported,
        ClockKind::Memory => gpu.memory_clocks_supported,
    };
    match supported {
        Some(false) => return PolicyControlResult::failed("unsupported_architecture"),
        None => return PolicyControlResult::failed("value_unreadable"),
        Some(true) => {}
    }
    let in_range = match kind {
        ClockKind::Graphics => gpu.graphics_clock_in_range(range),
        ClockKind::Memory => gpu.memory_clock_in_range(range),
    };
    if !in_range {
        return PolicyControlResult::failed("value_out_of_range");
    }
    *attempted = true;
    let flag = match kind {
        ClockKind::Graphics => "-lgc",
        ClockKind::Memory => "-lmc",
    };
    let arg = range.arg_string();
    if exec.nvidia_smi(&["-i", bus, flag, &arg]).exit.ok() {
        PolicyControlResult::new(PolicyActionStatus::Applied)
    } else {
        PolicyControlResult::failed("command_failed")
    }
}

fn reset_clock(
    exec: Exec<'_>,
    bus: &str,
    now: Result<&LiveGpuCapabilities, &str>,
    kind: ClockKind,
    attempted: &mut bool,
) -> PolicyControlResult {
    let gpu = match now {
        Ok(gpu) => gpu,
        Err(reason) => return PolicyControlResult::failed(reason),
    };
    let supported = match kind {
        ClockKind::Graphics => gpu.gpu_clocks_supported,
        ClockKind::Memory => gpu.memory_clocks_supported,
    };
    match supported {
        Some(false) => return PolicyControlResult::new(PolicyActionStatus::NotNeeded),
        None => return PolicyControlResult::failed("value_unreadable"),
        Some(true) => {}
    }
    *attempted = true;
    let flag = match kind {
        ClockKind::Graphics => "-rgc",
        ClockKind::Memory => "-rmc",
    };
    if exec.nvidia_smi(&["-i", bus, flag]).exit.ok() {
        PolicyControlResult::new(PolicyActionStatus::Reset)
    } else {
        PolicyControlResult::failed("command_failed")
    }
}

fn reset_power(
    exec: Exec<'_>,
    bus: &str,
    now: Result<&LiveGpuCapabilities, &str>,
    attempted: &mut bool,
) -> PolicyControlResult {
    let gpu = match now {
        Ok(gpu) => gpu,
        Err(reason) => return PolicyControlResult::failed(reason),
    };
    let (Some(cur), Some(default)) = (
        gpu.power_limit_watts.as_deref(),
        gpu.default_power_limit_watts.as_deref(),
    ) else {
        return PolicyControlResult::new(PolicyActionStatus::NotNeeded);
    };
    if power_milliwatts(cur).is_some() && power_milliwatts(cur) == power_milliwatts(default) {
        return PolicyControlResult::new(PolicyActionStatus::AlreadyMatched);
    }
    if !gpu.power_in_range(default) {
        return PolicyControlResult::failed("value_out_of_range");
    }
    *attempted = true;
    if exec.nvidia_smi(&["-i", bus, "-pl", default]).exit.ok() {
        PolicyControlResult::new(PolicyActionStatus::Reset)
    } else {
        PolicyControlResult::failed("command_failed")
    }
}

fn reset_persistence(
    exec: Exec<'_>,
    bus: &str,
    now: Result<&LiveGpuCapabilities, &str>,
    attempted: &mut bool,
) -> PolicyControlResult {
    let gpu = match now {
        Ok(gpu) => gpu,
        Err(reason) => return PolicyControlResult::failed(reason),
    };
    match gpu.persistence_mode {
        None => PolicyControlResult::new(PolicyActionStatus::NotNeeded),
        Some(false) => PolicyControlResult::new(PolicyActionStatus::AlreadyMatched),
        Some(true) => {
            *attempted = true;
            if exec.nvidia_smi(&["-i", bus, "-pm", "0"]).exit.ok() {
                PolicyControlResult::new(PolicyActionStatus::Reset)
            } else {
                PolicyControlResult::failed("command_failed")
            }
        }
    }
}

fn verify_authoritative(result: &mut PolicyControlResult, readback: Result<Option<bool>, &str>) {
    if !matches!(
        result.status,
        PolicyActionStatus::Applied | PolicyActionStatus::AlreadyMatched
    ) && result.reason.as_deref() != Some("command_failed")
    {
        return;
    }
    let matched = if result.status == PolicyActionStatus::AlreadyMatched {
        PolicyActionStatus::AlreadyMatched
    } else {
        PolicyActionStatus::Applied
    };
    *result = match readback {
        Ok(Some(true)) => PolicyControlResult::new(matched),
        Ok(Some(false)) if result.reason.as_deref() == Some("command_failed") => result.clone(),
        Ok(Some(false)) => PolicyControlResult::failed("readback_mismatch"),
        Ok(None) => PolicyControlResult::failed("value_unreadable"),
        Err(reason) => PolicyControlResult::failed(reason),
    };
}

fn verify_reset_authoritative(
    result: &mut PolicyControlResult,
    readback: Result<Option<bool>, &str>,
) {
    if !matches!(
        result.status,
        PolicyActionStatus::Reset | PolicyActionStatus::AlreadyMatched
    ) && result.reason.as_deref() != Some("command_failed")
    {
        return;
    }
    let matched = if result.status == PolicyActionStatus::AlreadyMatched {
        PolicyActionStatus::AlreadyMatched
    } else {
        PolicyActionStatus::Reset
    };
    *result = match readback {
        Ok(Some(true)) => PolicyControlResult::new(matched),
        Ok(Some(false)) if result.reason.as_deref() == Some("command_failed") => result.clone(),
        Ok(Some(false)) => PolicyControlResult::failed("readback_mismatch"),
        Ok(None) => PolicyControlResult::failed("value_unreadable"),
        Err(reason) => PolicyControlResult::failed(reason),
    };
}

/// Clock locks require exit code 0 AND a post-apply live clock within `[min, max]`: a failed
/// setter must never be promoted by an idle clock that happens to fall inside `[0, max]`.
fn verify_clock_lock(result: &mut PolicyControlResult, readback: Result<Option<bool>, &str>) {
    if result.status != PolicyActionStatus::Applied {
        return;
    }
    *result = match readback {
        Ok(Some(true)) => PolicyControlResult::new(PolicyActionStatus::Applied),
        Ok(Some(false)) => PolicyControlResult::failed("readback_mismatch"),
        Ok(None) => PolicyControlResult::failed("value_unreadable"),
        Err(reason) => PolicyControlResult::failed(reason),
    };
}

fn verify_clock_reset(result: &mut PolicyControlResult, readback: Result<bool, &str>) {
    if result.status != PolicyActionStatus::Reset {
        return;
    }
    *result = match readback {
        Ok(true) => PolicyControlResult::new(PolicyActionStatus::Reset),
        Ok(false) => PolicyControlResult::failed("value_unreadable"),
        Err(reason) => PolicyControlResult::failed(reason),
    };
}
