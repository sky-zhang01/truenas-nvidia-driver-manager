//! Persisted GPU settings must reach the public task detail without browser interception.

mod common;

use common::*;
use serde_json::{json, Value};
use truenas_nvidia_driver_manager::codes::CONTAINER_DATA_DIR;
use truenas_nvidia_driver_manager::startup::StartupProblem;
use truenas_nvidia_driver_manager::store::Paths;
use truenas_nvidia_driver_manager::task_state::{
    self, CheckRecord, Pass, Phase, ReadingJson, Status,
};

const ID: &str = "20260928T101530Z-3f9a0c12";

fn settings_record() -> Value {
    json!({
        "snapshot": [{
            "pci_bus_id": "00000000:01:00.0", "persistence_mode": true,
            "power_limit": "65.5", "default_power_limit": "70",
        }],
        "snapshot_error": null,
        "restore": [{
            "pci_bus_id": "00000000:01:00.0",
            "persistence_mode": {"status": "restored"},
            "power_limit": {"status": "could_not_restore", "reason": "value_out_of_range"},
        }],
        "skipped_reason": null,
    })
}

fn passing_check(pass: Pass) -> CheckRecord {
    CheckRecord {
        pass,
        since_before: ReadingJson::value(1),
        since_after: ReadingJson::value(2),
        refresh_ok: true,
        nvidia_smi: ReadingJson::value("580.178.04".into()),
        proc_version: ReadingJson::value("580.178.04".into()),
        expected: "580.178.04".into(),
        version_ok: true,
        passed: true,
        load_order: None,
        nvreg: None,
    }
}

fn persist_settings(host: &FakeHost, status: Status) {
    let mut state = write_state(host, ID, Status::Running, Some(Phase::Check));
    state.status = status;
    state.gpu_settings = Some(serde_json::from_value(settings_record()).unwrap());
    state.checks.push(passing_check(Pass::Update));
    if status == Status::StockRestored {
        state.checks.push(passing_check(Pass::Restore));
    }
    task_state::write(host, &Paths::new(CONTAINER_DATA_DIR), &state).unwrap();
    if status == Status::Running {
        host.set_unit(ID, "active", "running", "success", 0);
    }
}

#[tokio::test]
async fn settings_survive_reconciled_running_and_terminal_task_detail() {
    for status in [Status::Running, Status::Succeeded, Status::StockRestored] {
        let (app, cookie) = signed_in_app(default_host()).await;
        persist_settings(&app.host, status);
        let (code, detail) = get(&app, &format!("/api/tasks/{ID}"), Some(&cookie)).await;
        assert_eq!(code, 200, "{status:?}: {detail}");
        assert_eq!(detail["status"], status.as_str(), "{detail}");
        assert_eq!(
            detail.get("gpu_settings"),
            Some(&settings_record()),
            "{status:?}: {detail}"
        );
    }
}

#[tokio::test]
async fn settings_survive_task_detail_without_pid_host_reconciliation() {
    for status in [Status::Running, Status::Succeeded, Status::StockRestored] {
        let host = default_host();
        let mut startup = healthy_startup(&host);
        startup.pid_host_ok = false;
        startup.host_data_dir = None;
        startup.problems.push(StartupProblem::PidHost);
        let app = app(host, settings(), startup);
        let cookie = setup_app(&app, "longpass99").await;
        persist_settings(&app.host, status);
        let (code, detail) = get(&app, &format!("/api/tasks/{ID}"), Some(&cookie)).await;
        assert_eq!(code, 200, "{status:?}: {detail}");
        assert_eq!(detail["status"], status.as_str(), "{detail}");
        assert_eq!(
            detail.get("gpu_settings"),
            Some(&settings_record()),
            "{status:?}: {detail}"
        );
        assert_eq!(
            app.host.count("systemctl"),
            0,
            "unreconciled detail queried units"
        );
    }
}

#[tokio::test]
async fn existing_task_without_a_settings_snapshot_has_an_explicit_null() {
    let (app, cookie) = signed_in_app(default_host()).await;
    write_state(&app.host, ID, Status::Failed, Some(Phase::Check));
    let (code, detail) = get(&app, &format!("/api/tasks/{ID}"), Some(&cookie)).await;
    assert_eq!(code, 200, "{detail}");
    assert_eq!(detail.get("gpu_settings"), Some(&Value::Null), "{detail}");
}

#[tokio::test]
async fn unknown_task_detail_does_not_claim_a_settings_snapshot() {
    let (app, cookie) = signed_in_app(default_host()).await;
    app.host.set_unit(ID, "active", "running", "success", 0);
    let (code, detail) = get(&app, &format!("/api/tasks/{ID}"), Some(&cookie)).await;
    assert_eq!(code, 200, "{detail}");
    assert_eq!(detail["status"], "UNKNOWN", "{detail}");
    assert_eq!(detail.get("gpu_settings"), Some(&Value::Null), "{detail}");
}

#[tokio::test]
async fn interrupted_tasks_record_unconfirmed_settings_only_after_unloading_without_a_passing_check(
) {
    for (unloaded, passed, restored) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (true, false, true),
    ] {
        let (app, cookie) = signed_in_app(default_host()).await;
        let mut state = write_state(&app.host, ID, Status::Running, Some(Phase::Write));
        let mut settings = settings_record();
        if !restored {
            settings["restore"] = json!([]);
        }
        state.gpu_settings = Some(serde_json::from_value(settings.clone()).unwrap());
        if unloaded {
            state.replace.push(
                serde_json::from_value(
                    json!({"pass": "update", "unloaded": ["nvidia"], "reloaded": []}),
                )
                .unwrap(),
            );
        }
        if passed {
            state.checks.push(passing_check(Pass::Update));
        }
        task_state::write(&app.host, &Paths::new(CONTAINER_DATA_DIR), &state).unwrap();
        let (code, detail) = get(&app, &format!("/api/tasks/{ID}"), Some(&cookie)).await;
        assert_eq!(code, 200, "{detail}");
        assert_eq!(detail["status"], "INTERRUPTED", "{detail}");
        if unloaded && !passed && !restored {
            settings["skipped_reason"] = json!("driver_not_confirmed");
        }
        assert_eq!(
            detail["gpu_settings"], settings,
            "unloaded={unloaded}, passed={passed}, restored={restored}"
        );
        let persisted = app
            .host
            .file_text(Paths::new(CONTAINER_DATA_DIR).state(ID).to_str().unwrap())
            .unwrap();
        let persisted: Value = serde_json::from_str(&persisted).unwrap();
        assert_eq!(persisted["gpu_settings"], settings);
        assert!(!app
            .host
            .argv_log()
            .iter()
            .any(|argv| argv[0] == "nvidia-smi"
                && argv.iter().any(|arg| arg == "-pm" || arg == "-pl")));
    }
}
