//! Preserve only the user's own per-GPU settings across a checked driver swap.
mod reading;
mod restore;

use serde_json::json;

use crate::codes::LogKey;
use crate::runner::RunCtx;
use crate::task_state::gpu_settings::GpuSettingsRecord;
use crate::task_state::ReadingJson;

/// Persist once, before occupancy or unloading. An unreadable query never blocks an update;
/// an unconfirmed state write does, as with the runner's other pre-unload evidence.
pub fn capture(ctx: &mut RunCtx) -> bool {
    if ctx.state.gpu_settings.is_some()
        || matches!(
            ctx.state.loaded_version_start,
            Some(ReadingJson::NotLoaded { not_loaded: true })
        )
    {
        return true;
    }
    let (snapshot, snapshot_error) = match reading::query(ctx) {
        Ok(rows) => (rows, None),
        Err(reason) => (Vec::new(), Some(reason.to_string())),
    };
    let key = if snapshot_error.is_some() {
        LogKey::GpuSettingsSnapshotFailed
    } else {
        LogKey::GpuSettingsSnapshot
    };
    ctx.log(
        key,
        json!({"snapshot": snapshot, "snapshot_error": snapshot_error}),
    );
    ctx.state.gpu_settings = Some(GpuSettingsRecord {
        snapshot,
        snapshot_error,
        restore: Vec::new(),
        skipped_reason: None,
    });
    ctx.write_state()
}

/// Informational only: callers have already decided the task's outcome.
pub fn finish(ctx: &mut RunCtx, passed: bool) {
    if !ctx.state.modules_unloaded() {
        return;
    }
    let Some(mut record) = ctx.state.gpu_settings.take() else {
        return;
    };
    if record.restore.is_empty() && record.skipped_reason.is_none() {
        if passed {
            record.restore = restore::all(ctx, &record.snapshot);
        } else {
            record.skipped_reason = Some("driver_not_confirmed".into());
        }
        ctx.log(
            LogKey::GpuSettingsRestore,
            json!({"restore": record.restore, "skipped_reason": record.skipped_reason}),
        );
    }
    ctx.state.gpu_settings = Some(record);
    let _ = ctx.write_state();
}
