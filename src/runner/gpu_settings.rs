//! Preserve user per-GPU settings and apply declarative GPU policies across a checked driver swap.
pub mod policy;
pub mod reading;
mod restore;

use serde_json::json;

use crate::codes::LogKey;
use crate::runner::RunCtx;
use crate::store::{self, JsonRead};
use crate::task_state::gpu_settings::{GpuPolicyFile, GpuSettingsRecord};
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
        policy: None,
        policy_error: None,
    });
    ctx.write_state()
}

enum PolicyLoad {
    None,
    Valid(GpuPolicyFile),
    Error(&'static str),
}

fn load_saved_policy(ctx: &RunCtx) -> PolicyLoad {
    let read = policy::load(ctx.host.as_ref(), &ctx.paths);
    match read {
        JsonRead::Missing => PolicyLoad::None,
        JsonRead::Ok(pol) if pol.is_empty() => PolicyLoad::None,
        JsonRead::Ok(pol) => PolicyLoad::Valid(pol),
        other => PolicyLoad::Error(store::state_read_error_key(&other).unwrap_or("io_error")),
    }
}

/// Informational only: callers have already decided the task's outcome.
pub fn finish(ctx: &mut RunCtx, passed: bool) {
    let first_install = matches!(
        ctx.state.loaded_version_start,
        Some(ReadingJson::NotLoaded { not_loaded: true })
    );
    let unloaded = ctx.state.modules_unloaded();
    if !unloaded && !first_install {
        return;
    }

    let policy_load = load_saved_policy(ctx);
    let has_policy = !matches!(policy_load, PolicyLoad::None);

    let mut record = match ctx.state.gpu_settings.take() {
        Some(record) => record,
        None if has_policy => GpuSettingsRecord {
            snapshot: Vec::new(),
            snapshot_error: None,
            restore: Vec::new(),
            skipped_reason: None,
            policy: None,
            policy_error: None,
        },
        None => return,
    };

    if record.restore.is_empty() && record.skipped_reason.is_none() && record.policy_error.is_none()
    {
        if passed {
            match policy_load {
                PolicyLoad::None => {
                    record.restore = restore::all(ctx, &record.snapshot);
                }
                PolicyLoad::Valid(saved) => {
                    record.restore = restore::all_with_policy(ctx, &record.snapshot, &saved);
                    record.policy = Some(saved);
                }
                PolicyLoad::Error(err_key) => {
                    record.policy_error = Some(err_key.into());
                    record.restore = restore::all(ctx, &record.snapshot);
                }
            }
        } else {
            record.skipped_reason = Some("driver_not_confirmed".into());
            match policy_load {
                PolicyLoad::None => {}
                PolicyLoad::Valid(saved) => record.policy = Some(saved),
                PolicyLoad::Error(err_key) => record.policy_error = Some(err_key.into()),
            }
        }
        let mut log_body = json!({
            "restore": record.restore,
            "skipped_reason": record.skipped_reason,
        });
        if let Some(err) = &record.policy_error {
            log_body["policy_error"] = json!(err);
        }
        ctx.log(LogKey::GpuSettingsRestore, log_body);
    }
    ctx.state.gpu_settings = Some(record);
    let _ = ctx.write_state();
}
