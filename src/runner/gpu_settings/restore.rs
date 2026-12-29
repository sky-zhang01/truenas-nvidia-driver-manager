use std::collections::{BTreeMap, BTreeSet};

use super::policy;
use super::reading::{self, Exec};
use crate::codes::HOST_CMD_TIMEOUT;
use crate::host::{At, Cmd};
use crate::runner::RunCtx;
use crate::task_state::gpu_settings::{
    GpuPolicyEntry, GpuPolicyFile, GpuSettingsRestore, GpuSettingsSnapshot, SettingResult,
    SettingStatus,
};

/// Merge persisted per-GPU policy (taking precedence) with pre-swap snapshot fallback for
/// unmanaged persistence/power controls, then apply and verify via `policy::apply_targets`.
pub fn all_with_policy(
    ctx: &RunCtx,
    snapshot: &[GpuSettingsSnapshot],
    saved: &GpuPolicyFile,
) -> Vec<GpuSettingsRestore> {
    let mut buses = BTreeSet::new();
    for bus in saved.gpus.keys() {
        buses.insert(bus.clone());
    }
    for snap in snapshot {
        buses.insert(snap.pci_bus_id.clone());
    }
    let mut merged: BTreeMap<String, GpuPolicyEntry> = BTreeMap::new();
    for bus in &buses {
        let pol = saved.gpus.get(bus);
        let snap = snapshot.iter().find(|s| s.pci_bus_id == *bus);
        let persistence_mode = pol
            .and_then(|p| p.persistence_mode)
            .or_else(|| snap.and_then(|s| (s.persistence_mode == Some(true)).then_some(true)));
        let power_limit_watts = pol.and_then(|p| p.power_limit_watts.clone()).or_else(|| {
            snap.and_then(|s| match (&s.power_limit, &s.default_power_limit) {
                (Some(a), Some(b)) if a != b => Some(a.clone()),
                _ => None,
            })
        });
        let gpu_locked_clocks_mhz = pol.and_then(|p| p.gpu_locked_clocks_mhz);
        let memory_locked_clocks_mhz = pol.and_then(|p| p.memory_locked_clocks_mhz);
        merged.insert(
            bus.clone(),
            GpuPolicyEntry {
                persistence_mode,
                power_limit_watts,
                gpu_locked_clocks_mhz,
                memory_locked_clocks_mhz,
            },
        );
    }
    let applied = policy::apply_targets(Exec::Runner(ctx), &merged);
    buses
        .into_iter()
        .map(|bus| {
            let entry = merged.get(&bus);
            let res = applied.iter().find(|r| r.pci_bus_id == bus);
            match res {
                Some(r) => GpuSettingsRestore {
                    pci_bus_id: bus,
                    persistence_mode: r.persistence_mode.to_setting_result(),
                    power_limit: r.power_limit.to_setting_result(),
                    gpu_locked_clocks: entry
                        .and_then(|e| e.gpu_locked_clocks_mhz)
                        .map(|_| r.gpu_locked_clocks.to_setting_result()),
                    memory_locked_clocks: entry
                        .and_then(|e| e.memory_locked_clocks_mhz)
                        .map(|_| r.memory_locked_clocks.to_setting_result()),
                },
                None => GpuSettingsRestore {
                    pci_bus_id: bus,
                    persistence_mode: SettingResult::new(SettingStatus::NotNeeded),
                    power_limit: SettingResult::new(SettingStatus::NotNeeded),
                    gpu_locked_clocks: None,
                    memory_locked_clocks: None,
                },
            }
        })
        .collect()
}

pub fn all(ctx: &RunCtx, snapshot: &[GpuSettingsSnapshot]) -> Vec<GpuSettingsRestore> {
    // No query or setting command when every captured item was at its default.
    let needs_read = snapshot.iter().any(|s| {
        s.persistence_mode == Some(true)
            || matches!((&s.power_limit, &s.default_power_limit), (Some(a), Some(b)) if a != b)
    });
    let current = if needs_read {
        reading::query(ctx)
    } else {
        Ok(Vec::new())
    };
    let mut results: Vec<(bool, GpuSettingsRestore)> = snapshot
        .iter()
        .map(|old| {
            let now = current.as_ref().map_err(|r| *r).and_then(|rows| {
                rows.iter()
                    .find(|r| r.pci_bus_id == old.pci_bus_id)
                    .ok_or("gpu_not_found")
            });
            let mut attempted = false;
            let result = GpuSettingsRestore {
                pci_bus_id: old.pci_bus_id.clone(),
                persistence_mode: persistence(ctx, old, now, &mut attempted),
                power_limit: power(ctx, old, now, &mut attempted),
                gpu_locked_clocks: None,
                memory_locked_clocks: None,
            };
            (attempted, result)
        })
        .collect();
    if results.iter().any(|(attempted, _)| *attempted) {
        let readback = reading::query(ctx);
        for (old, (attempted, result)) in snapshot.iter().zip(results.iter_mut()) {
            if !*attempted {
                continue;
            }
            let after = readback.as_ref().map_err(|r| *r).and_then(|rows| {
                rows.iter()
                    .find(|r| r.pci_bus_id == old.pci_bus_id)
                    .ok_or("gpu_not_found")
            });
            verify(
                &mut result.persistence_mode,
                after.map(|s| s.persistence_mode),
            );
            verify(
                &mut result.power_limit,
                after.map(|s| {
                    s.power_limit
                        .as_ref()
                        .map(|v| Some(v) == old.power_limit.as_ref())
                }),
            );
        }
    }
    results.into_iter().map(|(_, r)| r).collect()
}

fn persistence(
    ctx: &RunCtx,
    old: &GpuSettingsSnapshot,
    now: Result<&GpuSettingsSnapshot, &str>,
    attempted: &mut bool,
) -> SettingResult {
    match old.persistence_mode {
        Some(false) | None => SettingResult::new(SettingStatus::NotNeeded),
        Some(true) => match now.map(|s| s.persistence_mode) {
            Err(reason) => SettingResult::failed(reason),
            Ok(None) => SettingResult::failed("value_unreadable"),
            Ok(Some(true)) => SettingResult::new(SettingStatus::AlreadyMatched),
            Ok(Some(false)) => set(ctx, &old.pci_bus_id, "-pm", "1", attempted),
        },
    }
}

fn power(
    ctx: &RunCtx,
    old: &GpuSettingsSnapshot,
    now: Result<&GpuSettingsSnapshot, &str>,
    attempted: &mut bool,
) -> SettingResult {
    let (Some(target), Some(default)) = (&old.power_limit, &old.default_power_limit) else {
        return SettingResult::new(SettingStatus::NotNeeded);
    };
    if target == default {
        return SettingResult::new(SettingStatus::NotNeeded);
    }
    match now.map(|s| &s.power_limit) {
        Err(reason) => SettingResult::failed(reason),
        Ok(None) => SettingResult::failed("value_unreadable"),
        Ok(Some(current)) if current == target => SettingResult::new(SettingStatus::AlreadyMatched),
        Ok(Some(_)) if !reading::in_range(ctx, &old.pci_bus_id, target) => {
            SettingResult::failed("value_out_of_range")
        }
        Ok(Some(_)) => set(ctx, &old.pci_bus_id, "-pl", target, attempted),
    }
}

fn set(ctx: &RunCtx, bus: &str, option: &str, value: &str, attempted: &mut bool) -> SettingResult {
    *attempted = true;
    let cmd = Cmd::new(At::Host, "nvidia-smi", HOST_CMD_TIMEOUT).args(["-i", bus, option, value]);
    if ctx.cmd(&cmd).exit.ok() {
        SettingResult::new(SettingStatus::Restored)
    } else {
        SettingResult::failed("command_failed")
    }
}

fn verify(result: &mut SettingResult, readback: Result<Option<bool>, &str>) {
    if !matches!(
        result.status,
        SettingStatus::Restored | SettingStatus::AlreadyMatched
    ) && result.reason.as_deref() != Some("command_failed")
    {
        return;
    }
    let matched = if result.status == SettingStatus::AlreadyMatched {
        SettingStatus::AlreadyMatched
    } else {
        SettingStatus::Restored
    };
    *result = match readback {
        Ok(Some(true)) => SettingResult::new(matched),
        Ok(Some(false)) if result.reason.as_deref() == Some("command_failed") => result.clone(),
        Ok(Some(false)) => SettingResult::failed("readback_mismatch"),
        Ok(None) => SettingResult::failed("value_unreadable"),
        Err(reason) => SettingResult::failed(reason),
    };
}
