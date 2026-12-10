use super::reading;
use crate::codes::HOST_CMD_TIMEOUT;
use crate::host::{At, Cmd};
use crate::runner::RunCtx;
use crate::task_state::gpu_settings::{
    GpuSettingsRestore, GpuSettingsSnapshot, SettingResult, SettingStatus,
};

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
    snapshot
        .iter()
        .map(|old| {
            let now = current.as_ref().map_err(|r| *r).and_then(|rows| {
                rows.iter()
                    .find(|r| r.pci_bus_id == old.pci_bus_id)
                    .ok_or("gpu_not_found")
            });
            let mut attempted = false;
            let mut result = GpuSettingsRestore {
                pci_bus_id: old.pci_bus_id.clone(),
                persistence_mode: persistence(ctx, old, now, &mut attempted),
                power_limit: power(ctx, old, now, &mut attempted),
            };
            if attempted {
                let readback = reading::query(ctx);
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
            result
        })
        .collect()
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
