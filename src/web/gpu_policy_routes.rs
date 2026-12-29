use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

use crate::host::HostLock;
use crate::runner::gpu_settings::policy;
use crate::runner::gpu_settings::reading::{self, Exec, LiveGpuCapabilities, QueryError};
use crate::task_state::gpu_settings::{
    normalize_bus, GpuPolicyApplyResult, GpuPolicyEntry, GpuPolicyFile,
};

fn query_error_reason_json(err: QueryError, timeout: Duration) -> Value {
    match err {
        QueryError::CommandFailed(exit) => {
            let (key, params) = exit.reason_parts(timeout);
            json!({"key": key, "params": params})
        }
        QueryError::ValueUnreadable => json!({"key": REASON_FORMAT_UNRECOGNIZED, "params": {}}),
    }
}

fn live_json(live: Result<Vec<LiveGpuCapabilities>, QueryError>, timeout: Duration) -> Value {
    match live {
        Ok(gpus) => json!({"value": gpus}),
        Err(err) => json!({"unknown": query_error_reason_json(err, timeout)}),
    }
}

fn active_blocker_unknown_json(active: &crate::tasks::ActiveState) -> Option<Value> {
    match active.blocker()? {
        crate::tasks::Blocker::Running { .. } => {
            Some(json!({"unknown": {"key": REASON_TASK_RUNNING, "params": {}}}))
        }
        crate::tasks::Blocker::Unreadable { reason } => {
            Some(json!({"unknown": {"key": reason.key, "params": reason.params}}))
        }
    }
}

fn policy_unreadable_error(read: &store::JsonRead<GpuPolicyFile>) -> ApiError {
    let reason = store::state_read_error_key(read).unwrap_or("io_error");
    ApiError::new(StatusCode::CONFLICT, "gpu_policy.unreadable").params(json!({"reason": reason}))
}

/// Holds both host-global locks across live GPU inspection/mutation so concurrent
/// `POST /api/tasks` cannot start a driver swap while `nvidia-smi` (including 470 fallback) runs.
/// Always releases `execution_lock` before `control_lock` so a waiting task submit cannot spawn
/// a runner that collides with a still-held `execution_lock`.
struct GpuLiveGuard {
    exec: Option<Box<dyn HostLock + Send>>,
    control: Option<Box<dyn HostLock + Send>>,
}

impl GpuLiveGuard {
    fn new(exec: Box<dyn HostLock + Send>, control: Box<dyn HostLock + Send>) -> Self {
        Self {
            exec: Some(exec),
            control: Some(control),
        }
    }
}

impl Drop for GpuLiveGuard {
    fn drop(&mut self) {
        if let Some(mut exec) = self.exec.take() {
            let _ = exec.release();
        }
        if let Some(mut control) = self.control.take() {
            let _ = control.release();
        }
    }
}

enum LiveAccess {
    Granted(GpuLiveGuard),
    Cancelled,
    Active(crate::tasks::ActiveState),
    LockBusy,
    LockError(crate::admission::Blocked),
}

/// Acquire `control_lock -> active_state_readonly -> try_execution_lock` without mutating host
/// or task state. Callers taking `process_lock` must hold it before calling this function.
fn acquire_gpu_live_access(
    h: &dyn Host,
    p: &Paths,
    control_wait: Duration,
    cancel: Option<&AtomicBool>,
) -> LiveAccess {
    let is_cancelled = || cancel.is_some_and(|c| c.load(Ordering::Acquire));
    if is_cancelled() {
        return LiveAccess::Cancelled;
    }
    let control = match crate::admission::control_lock(h, control_wait) {
        Ok(lock) => lock,
        Err(blocked) => return LiveAccess::LockError(blocked),
    };
    if is_cancelled() {
        drop(control);
        return LiveAccess::Cancelled;
    }
    let active = crate::tasks::active_state_readonly(h, p);
    if active.blocker().is_some() {
        drop(control);
        return LiveAccess::Active(active);
    }
    if is_cancelled() {
        drop(control);
        return LiveAccess::Cancelled;
    }
    match crate::admission::try_execution_lock(h) {
        Ok(Some(exec)) => {
            let guard = GpuLiveGuard::new(exec, control);
            if is_cancelled() {
                drop(guard);
                return LiveAccess::Cancelled;
            }
            LiveAccess::Granted(guard)
        }
        Ok(None) => {
            drop(control);
            LiveAccess::LockBusy
        }
        Err(blocked) => {
            drop(control);
            LiveAccess::LockError(blocked)
        }
    }
}

fn acquire_mutating_live_guard(ctx: &Ctx) -> Result<GpuLiveGuard, ApiError> {
    if !ctx.startup.pid_host_ok {
        return Err(ApiError::new(
            StatusCode::CONFLICT,
            "gpu_policy.startup_blocked",
        ));
    }
    match acquire_gpu_live_access(
        ctx.host.as_ref(),
        &ctx.paths,
        crate::admission::LOCK_WAIT,
        None,
    ) {
        LiveAccess::Granted(guard) => Ok(guard),
        LiveAccess::Active(_)
        | LiveAccess::LockBusy
        | LiveAccess::LockError(_)
        | LiveAccess::Cancelled => Err(ApiError::new(
            StatusCode::CONFLICT,
            "gpu_policy.task_running",
        )),
    }
}

fn validate_against_live(
    entry: &GpuPolicyEntry,
    gpu: &LiveGpuCapabilities,
) -> Result<(), ApiError> {
    if let Some(power) = entry.power_limit_watts.as_deref() {
        if !gpu.power_in_range(power) {
            return Err(
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "gpu_policy.out_of_range").params(
                    json!({
                        "field": "power_limit_watts",
                        "min": gpu.min_power_limit_watts,
                        "max": gpu.max_power_limit_watts,
                    }),
                ),
            );
        }
    }
    if let Some(range) = entry.gpu_locked_clocks_mhz {
        if gpu.gpu_clocks_supported == Some(false) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "gpu_policy.unsupported_architecture",
            )
            .params(json!({
                "field": "gpu_locked_clocks_mhz",
                "compute_cap": gpu.compute_cap,
            })));
        }
        if !gpu.graphics_clock_in_range(range) {
            return Err(
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "gpu_policy.out_of_range").params(
                    json!({
                        "field": "gpu_locked_clocks_mhz",
                        "max": gpu.max_graphics_clock_mhz,
                    }),
                ),
            );
        }
    }
    if let Some(range) = entry.memory_locked_clocks_mhz {
        if gpu.memory_clocks_supported == Some(false) {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                "gpu_policy.unsupported_architecture",
            )
            .params(json!({
                "field": "memory_locked_clocks_mhz",
                "compute_cap": gpu.compute_cap,
            })));
        }
        if !gpu.memory_clock_in_range(range) {
            return Err(
                ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "gpu_policy.out_of_range").params(
                    json!({
                        "field": "memory_locked_clocks_mhz",
                        "max": gpu.max_memory_clock_mhz,
                    }),
                ),
            );
        }
    }
    Ok(())
}

pub(super) async fn get_gpu_policy(State((ctx, _)): State<AppState>) -> Response {
    let h_policy = ctx.host.clone();
    let p_policy = ctx.paths.clone();
    let policy_read = bounded_reading(move || policy::load(h_policy.as_ref(), &p_policy));

    let pid_host_ok = ctx.startup.pid_host_ok;
    let h_live = ctx.host.clone();
    let p_live = ctx.paths.clone();
    let live_read = async move {
        if !pid_host_ok {
            return startup_unknown_json();
        }
        struct CancelOnDrop(Arc<AtomicBool>);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let _cancel_guard = CancelOnDrop(cancel.clone());
        let cancel_worker = cancel.clone();
        let deadline = h_live.now() + READING_TIMEOUT;
        let work = tokio::task::spawn_blocking(move || {
            let remaining = deadline.saturating_duration_since(h_live.now());
            if cancel_worker.load(Ordering::Acquire) || remaining.is_zero() {
                return ReadingFailure::TimedOut(READING_TIMEOUT).unknown_json();
            }
            let _live_guard = match acquire_gpu_live_access(
                h_live.as_ref(),
                &p_live,
                remaining,
                Some(&cancel_worker),
            ) {
                LiveAccess::Granted(guard) => guard,
                LiveAccess::Cancelled => {
                    return ReadingFailure::TimedOut(READING_TIMEOUT).unknown_json();
                }
                LiveAccess::Active(active) => {
                    return active_blocker_unknown_json(&active).unwrap_or_else(
                        || json!({"unknown": {"key": REASON_TASK_RUNNING, "params": {}}}),
                    );
                }
                LiveAccess::LockBusy => {
                    return json!({"unknown": {"key": ADMISSION_LOCK_BUSY, "params": {}}});
                }
                LiveAccess::LockError(blocked) => {
                    return json!({"unknown": {"key": blocked.key, "params": blocked.params}});
                }
            };
            if cancel_worker.load(Ordering::Acquire) || h_live.now() >= deadline {
                return ReadingFailure::TimedOut(READING_TIMEOUT).unknown_json();
            }
            let exec = Exec::BoundedHost {
                host: h_live.as_ref(),
                max_timeout: HOST_QUERY_TIMEOUT,
                cancel: &cancel_worker,
                deadline,
            };
            live_json(reading::query_capabilities(exec), READING_TIMEOUT)
        });
        match tokio::time::timeout(READING_TIMEOUT, work).await {
            Ok(Ok(live)) => live,
            Ok(Err(_)) => ReadingFailure::Failed.unknown_json(),
            Err(_) => {
                cancel.store(true, Ordering::Release);
                ReadingFailure::TimedOut(READING_TIMEOUT).unknown_json()
            }
        }
    };

    let (policy_read, live) = tokio::join!(policy_read, live_read);
    let (policy_val, policy_error) = match policy_read {
        Ok(store::JsonRead::Missing) => (json!(GpuPolicyFile::default()), Value::Null),
        Ok(store::JsonRead::Ok(file)) => (json!(file), Value::Null),
        Ok(other) => {
            let reason = store::state_read_error_key(&other).unwrap_or("io_error");
            (
                Value::Null,
                json!({"key": "gpu_policy.unreadable", "params": {"reason": reason}}),
            )
        }
        Err(_) => (
            Value::Null,
            json!({"key": "gpu_policy.unreadable", "params": {"reason": "io_error"}}),
        ),
    };

    with_common_headers(json_response(json!({
        "policy": policy_val,
        "policy_error": policy_error,
        "live": live,
        "pid_host_ok": pid_host_ok,
    })))
}

/// Distinguishes an omitted JSON `"policy"` key from an explicit `"policy": null`.
#[derive(Default)]
enum RequiredNullable<T> {
    #[default]
    Missing,
    Present(Option<T>),
}

impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for RequiredNullable<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Option::<T>::deserialize(deserializer).map(RequiredNullable::Present)
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PutGpuPolicyRequest {
    pci_bus_id: String,
    #[serde(default)]
    policy: RequiredNullable<GpuPolicyEntry>,
    #[serde(default)]
    apply: bool,
}

pub(super) async fn put_gpu_policy(
    State((ctx, _)): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<PutGpuPolicyRequest>,
) -> Response {
    let Some(bus) = normalize_bus(&req.pci_bus_id) else {
        return ApiError::new(StatusCode::BAD_REQUEST, "request.invalid").into_response();
    };
    let RequiredNullable::Present(policy_opt) = req.policy else {
        return ApiError::new(StatusCode::BAD_REQUEST, "request.invalid").into_response();
    };
    let canonical_entry = match policy_opt {
        Some(entry) => match entry.canonicalize() {
            Ok(entry) if entry.is_empty() => None,
            Ok(entry) => Some(entry),
            Err(field) => {
                return ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "gpu_policy.invalid")
                    .params(json!({"field": field}))
                    .into_response();
            }
        },
        None => None,
    };
    let apply = req.apply;
    let ctx2 = ctx.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _guard = ctx2.process_lock.blocking_lock();
        if let Some(response) = reject_if_session_lost(&ctx2, &headers) {
            return response;
        }
        let h = ctx2.host.as_ref();
        let p = &ctx2.paths;
        let mut _live_guard: Option<GpuLiveGuard> = None;
        let live_blocked = if apply {
            match acquire_mutating_live_guard(&ctx2) {
                Ok(guard) => {
                    _live_guard = Some(guard);
                    None
                }
                Err(err) => return err.into_response(),
            }
        } else if !ctx2.startup.pid_host_ok {
            Some(startup_unknown_json())
        } else {
            match acquire_gpu_live_access(h, p, crate::admission::LOCK_WAIT, None) {
                LiveAccess::Granted(guard) => {
                    _live_guard = Some(guard);
                    None
                }
                LiveAccess::Active(active) => active_blocker_unknown_json(&active),
                LiveAccess::LockBusy => {
                    Some(json!({"unknown": {"key": ADMISSION_LOCK_BUSY, "params": {}}}))
                }
                LiveAccess::LockError(blocked) => {
                    Some(json!({"unknown": {"key": blocked.key, "params": blocked.params}}))
                }
                LiveAccess::Cancelled => {
                    Some(json!({"unknown": {"key": REASON_TASK_RUNNING, "params": {}}}))
                }
            }
        };
        let mut current = match policy::load(h, p) {
            store::JsonRead::Missing => GpuPolicyFile::default(),
            store::JsonRead::Ok(file) => file,
            other => return policy_unreadable_error(&other).into_response(),
        };

        let mut cached_live: Option<Result<Vec<LiveGpuCapabilities>, QueryError>> = None;
        if let Some(entry) = &canonical_entry {
            if live_blocked.is_none() {
                let live = reading::query_capabilities(Exec::Host(h, HOST_QUERY_TIMEOUT));
                if let Ok(gpus) = &live {
                    if let Some(gpu) = gpus.iter().find(|g| g.pci_bus_id == bus) {
                        if let Err(err) = validate_against_live(entry, gpu) {
                            return err.into_response();
                        }
                    }
                }
                cached_live = Some(live);
            }
            if !current.gpus.contains_key(&bus) && current.gpus.len() >= MAX_POLICY_GPUS {
                return ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "gpu_policy.invalid")
                    .params(json!({"field": "gpus"}))
                    .into_response();
            }
            current.gpus.insert(bus.clone(), entry.clone());
        } else {
            current.gpus.remove(&bus);
        }

        if let Err(e) = policy::save(h, p, &current) {
            return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "gpu_policy.unsaved")
                .params(json!({"reason": crate::log::io_reason_key(&e)}))
                .into_response();
        }
        crate::log::info_json(Event::GpuPolicySaved, &[("pci_bus_id", json!(bus))]);

        let (results, live_val) = if apply {
            let mut single = BTreeMap::new();
            if let Some(entry) = current.gpus.get(&bus) {
                single.insert(bus.clone(), entry.clone());
            }
            let (results, live) =
                policy::apply_targets_with_live(Exec::Host(h, HOST_QUERY_TIMEOUT), &single);
            log_apply_results(&results);
            (results, live_json(live, HOST_QUERY_TIMEOUT))
        } else if let Some(blocked) = live_blocked {
            (Vec::new(), blocked)
        } else {
            let live = cached_live
                .unwrap_or_else(|| reading::query_capabilities(Exec::Host(h, HOST_QUERY_TIMEOUT)));
            (Vec::new(), live_json(live, HOST_QUERY_TIMEOUT))
        };

        json_response(json!({
            "policy": current,
            "results": results,
            "live": live_val,
        }))
    })
    .await;
    match result {
        Ok(response) => with_common_headers(response),
        Err(_) => internal().into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ApplyGpuPolicyRequest {
    #[serde(default)]
    pci_bus_id: Option<String>,
}

pub(super) async fn apply_gpu_policy(
    State((ctx, _)): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<ApplyGpuPolicyRequest>,
) -> Response {
    let only_bus = match req.pci_bus_id {
        Some(raw) => match normalize_bus(&raw) {
            Some(bus) => Some(bus),
            None => {
                return ApiError::new(StatusCode::BAD_REQUEST, "request.invalid").into_response()
            }
        },
        None => None,
    };
    let ctx2 = ctx.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _guard = ctx2.process_lock.blocking_lock();
        if let Some(response) = reject_if_session_lost(&ctx2, &headers) {
            return response;
        }
        let _live_guard = match acquire_mutating_live_guard(&ctx2) {
            Ok(guard) => guard,
            Err(err) => return err.into_response(),
        };
        let h = ctx2.host.as_ref();
        let p = &ctx2.paths;
        let saved = match policy::load(h, p) {
            store::JsonRead::Missing => GpuPolicyFile::default(),
            store::JsonRead::Ok(file) => file,
            other => return policy_unreadable_error(&other).into_response(),
        };
        let targets: BTreeMap<String, GpuPolicyEntry> = match &only_bus {
            Some(bus) => saved
                .gpus
                .get(bus)
                .map(|entry| BTreeMap::from([(bus.clone(), entry.clone())]))
                .unwrap_or_default(),
            None => saved.gpus.clone(),
        };
        let (results, live) =
            policy::apply_targets_with_live(Exec::Host(h, HOST_QUERY_TIMEOUT), &targets);
        if !results.is_empty() {
            log_apply_results(&results);
        }
        json_response(json!({
            "policy": saved,
            "results": results,
            "live": live_json(live, HOST_QUERY_TIMEOUT),
        }))
    })
    .await;
    match result {
        Ok(response) => with_common_headers(response),
        Err(_) => internal().into_response(),
    }
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResetGpuPolicyRequest {
    #[serde(default)]
    pci_bus_id: Option<String>,
    #[serde(default)]
    clear_policy: bool,
}

pub(super) async fn reset_gpu_policy(
    State((ctx, _)): State<AppState>,
    headers: HeaderMap,
    JsonBody(req): JsonBody<ResetGpuPolicyRequest>,
) -> Response {
    let only_bus = match req.pci_bus_id {
        Some(raw) => match normalize_bus(&raw) {
            Some(bus) => Some(bus),
            None => {
                return ApiError::new(StatusCode::BAD_REQUEST, "request.invalid").into_response()
            }
        },
        None => None,
    };
    let clear_policy = req.clear_policy;
    let ctx2 = ctx.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _guard = ctx2.process_lock.blocking_lock();
        if let Some(response) = reject_if_session_lost(&ctx2, &headers) {
            return response;
        }
        let _live_guard = match acquire_mutating_live_guard(&ctx2) {
            Ok(guard) => guard,
            Err(err) => return err.into_response(),
        };
        let h = ctx2.host.as_ref();
        let p = &ctx2.paths;

        let updated_policy = if clear_policy {
            let next = match &only_bus {
                None => GpuPolicyFile::default(),
                Some(bus) => match policy::load(h, p) {
                    store::JsonRead::Missing => GpuPolicyFile::default(),
                    store::JsonRead::Ok(mut file) => {
                        file.gpus.remove(bus);
                        file
                    }
                    other => return policy_unreadable_error(&other).into_response(),
                },
            };
            if let Err(e) = policy::save(h, p, &next) {
                return ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "gpu_policy.unsaved")
                    .params(json!({"reason": crate::log::io_reason_key(&e)}))
                    .into_response();
            }
            Some(next)
        } else {
            match policy::load(h, p) {
                store::JsonRead::Missing => Some(GpuPolicyFile::default()),
                store::JsonRead::Ok(file) => Some(file),
                _ => None,
            }
        };

        let outcome = policy::reset_gpus(Exec::Host(h, HOST_QUERY_TIMEOUT), only_bus.as_deref());
        let reset_error = outcome
            .inventory_error
            .map(|err| query_error_reason_json(err, HOST_QUERY_TIMEOUT));
        if let Some(err) = outcome.inventory_error {
            let (key, params) = match err {
                QueryError::CommandFailed(exit) => exit.reason_parts(HOST_QUERY_TIMEOUT),
                QueryError::ValueUnreadable => (REASON_FORMAT_UNRECOGNIZED, json!({})),
            };
            crate::log::error_json(
                Event::GpuPolicyApplyFailed,
                &[
                    ("reason", crate::log::reason_object(key, params, None)),
                    ("results", json!(outcome.results)),
                ],
            );
        } else if outcome
            .results
            .iter()
            .any(GpuPolicyApplyResult::has_failure)
        {
            crate::log::error_json(
                Event::GpuPolicyApplyFailed,
                &[
                    (
                        "reason",
                        crate::log::reason_object("gpu_policy.reset_failed", json!({}), None),
                    ),
                    ("results", json!(outcome.results)),
                ],
            );
        } else {
            crate::log::info_json(
                Event::GpuPolicyReset,
                &[("results", json!(outcome.results))],
            );
        }

        json_response(json!({
            "policy": updated_policy,
            "policy_cleared": clear_policy,
            "results": outcome.results,
            "reset_error": reset_error,
            "live": live_json(outcome.live, HOST_QUERY_TIMEOUT),
        }))
    })
    .await;
    match result {
        Ok(response) => with_common_headers(response),
        Err(_) => internal().into_response(),
    }
}

fn log_apply_results(results: &[GpuPolicyApplyResult]) {
    if results.iter().any(GpuPolicyApplyResult::has_failure) {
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
