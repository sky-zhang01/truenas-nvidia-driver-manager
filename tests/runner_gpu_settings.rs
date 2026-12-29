//! User GPU settings survive a verified replacement, without deciding its outcome.
mod common;

use std::sync::Arc;

use common::*;
use serde_json::{json, Value};
use truenas_nvidia_driver_manager::codes::*;
use truenas_nvidia_driver_manager::runner;
use truenas_nvidia_driver_manager::store::Paths;
use truenas_nvidia_driver_manager::task_state::{self, *};

const ID: &str = "20260928T101530Z-3f9a0c12";
const BUS: &str = "00000000:01:00.0";
const QUERY: [&str; 2] = [
    "--query-gpu=pci.bus_id,persistence_mode,power.limit,power.default_limit",
    "--format=csv,noheader,nounits",
];

fn scene() -> FakeHost {
    let host = FakeHost::new();
    host.remove_mount("/usr");
    host.add_mount("tank/ROOT/default/usr", "/usr", "zfs", "ro");
    host.put_file(CANONICAL_PATH, b"old driver".to_vec());
    host.put_link("/run/extensions/nvidia.raw", CANONICAL_PATH);
    host.load_module("nvidia", 0, &[]);
    let paths = Paths::new(HOST_DATA_DIR);
    let row_id = format!("{ID}-build");
    let record = truenas_nvidia_driver_manager::drivers::Record {
        kind: RowKind::Official,
        version: "580.178.04".into(),
        sha256: sha256_hex(b"new driver"),
        size: 10,
        target_kernel: KERNEL.into(),
        created_at: 1,
        fingerprint: None,
        original_of: None,
        keep: None,
        gpu_unlock_targets: Vec::new(),
        nvreg: Default::default(),
    };
    let row = paths.row_dir(&row_id);
    host.put_file(
        row.join("nvidia.raw").to_str().unwrap(),
        b"new driver".to_vec(),
    );
    host.put_text(
        row.join("record.json").to_str().unwrap(),
        &json!(record).to_string(),
    );
    host.set_listing(
        row.join("nvidia.raw").to_str().unwrap(),
        &canonical_listing(KERNEL, "580.178.04"),
    );
    let plan = sample_plan(PlanSource::Local {
        row_id,
        row_kind: RowKind::Official,
        fingerprint: None,
        sha256: record.sha256,
    });
    task_state::write(
        &host,
        &paths,
        &new_state(ID, 1, plan, Phase::ReadLoadedVersion),
    )
    .unwrap();
    host
}

fn reading(host: &FakeHost, text: &str) {
    host.preset_once("nvidia-smi", &QUERY, FakeOutput::stdout(text));
}

fn readings(host: &FakeHost, rows: &[String]) {
    // Presets override earlier matches; register a chronological script in reverse.
    for row in rows.iter().rev() {
        reading(host, row);
    }
}

fn run(host: &FakeHost) -> Value {
    let _scope = host.enter_runner_scope();
    let _ = runner::run_with(Arc::new(host.clone()), Paths::new(HOST_DATA_DIR), ID);
    serde_json::from_str(
        &host
            .file_text(Paths::new(HOST_DATA_DIR).state(ID).to_str().unwrap())
            .unwrap(),
    )
    .unwrap()
}

fn writes(host: &FakeHost) -> Vec<Vec<String>> {
    host.argv_log()
        .into_iter()
        .filter(|a| a[0] == "nvidia-smi" && a.iter().any(|s| s == "-pm" || s == "-pl"))
        .collect()
}

#[test]
fn verified_update_restores_original_values_and_reads_them_back() {
    let host = scene();
    readings(
        &host,
        &[
            format!("{BUS}, Enabled, 65.00, 70.00\n"),
            format!("{BUS}, Disabled, 70.00, 70.00\n"),
            format!("{BUS}, Enabled, 65.00, 70.00\n"),
        ],
    );
    let state = run(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(state["gpu_settings"]["snapshot"][0]["power_limit"], "65");
    assert_eq!(
        state["gpu_settings"]["restore"][0]["persistence_mode"]["status"],
        "restored"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][0]["power_limit"]["status"],
        "restored"
    );
    assert_eq!(
        writes(&host),
        vec![
            vec!["nvidia-smi", "-i", BUS, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS, "-pl", "65"]
        ]
    );
}

fn settings_ctx(host: &FakeHost) -> runner::RunCtx {
    runner::RunCtx {
        host: Arc::new(host.clone()),
        paths: Paths::new(HOST_DATA_DIR),
        id: ID.into(),
        state: new_state(ID, 1, sample_plan(PlanSource::Official), Phase::Check),
        build_deadline: None,
    }
}

fn restore_settings(host: &FakeHost, passed: bool) -> Value {
    let mut ctx = settings_ctx(host);
    assert!(runner::gpu_settings::capture(&mut ctx));
    record_unload(&mut ctx);
    runner::gpu_settings::finish(&mut ctx, passed);
    json!(ctx.state.gpu_settings.unwrap())
}

fn record_unload(ctx: &mut runner::RunCtx) {
    ctx.state.replace.push(
        serde_json::from_value(json!({"pass": "update", "unloaded": ["nvidia"], "reloaded": []}))
            .unwrap(),
    );
}

fn count_queries(host: &FakeHost) -> usize {
    host.argv_log()
        .iter()
        .filter(|a| a.get(1).map(String::as_str) == Some(QUERY[0]))
        .count()
}

#[test]
fn defaults_and_already_matching_values_never_write() {
    for (row, expected, queries) in [
        ("Disabled, 70.00, 70.00", "not_needed", 1),
        ("Enabled, 65.00, 70.00", "already_matched", 2),
    ] {
        let host = scene();
        host.preset(
            "nvidia-smi",
            &QUERY,
            FakeOutput::stdout(&format!("{BUS}, {row}\n")),
        );
        let state = run(&host);
        assert_eq!(state["status"], "SUCCEEDED");
        for item in ["power_limit", "persistence_mode"] {
            assert_eq!(
                state["gpu_settings"]["restore"][0][item]["status"],
                expected
            );
        }
        assert!(writes(&host).is_empty());
        assert_eq!(count_queries(&host), queries);
    }
}

#[test]
fn failed_final_driver_check_applies_nothing() {
    let host = scene();
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    host.preset(
        "nvidia-smi",
        &["--query-gpu=driver_version", "--format=csv,noheader"],
        FakeOutput::stdout("wrong version\n"),
    );
    let state = run(&host);
    assert_eq!(state["status"], "FAILED");
    assert_eq!(
        state["gpu_settings"]["skipped_reason"],
        "driver_not_confirmed"
    );
    assert!(writes(&host).is_empty());
    assert_eq!(count_queries(&host), 1);
}

#[test]
fn unreadable_values_are_not_guessed_and_missing_gpus_are_named() {
    for (before, after, reason) in [
        (
            "Enabled, 65, 70",
            "[N/A], [Not Supported], 70",
            "value_unreadable",
        ),
        ("Enabled, 65, 70", "missing", "gpu_not_found"),
    ] {
        let host = scene();
        let now = if after == "missing" {
            "00000000:02:00.0, Disabled, 70, 70\n".into()
        } else {
            format!("{BUS}, {after}\n")
        };
        readings(&host, &[format!("{BUS}, {before}\n"), now]);
        let record = restore_settings(&host, true);
        for item in ["persistence_mode", "power_limit"] {
            assert_eq!(record["restore"][0][item]["status"], "could_not_restore");
            assert_eq!(record["restore"][0][item]["reason"], reason);
        }
        assert!(writes(&host).is_empty());
    }
}

#[test]
fn new_driver_range_blocks_only_power_and_does_not_fail_the_task() {
    let host = scene();
    readings(
        &host,
        &[
            format!("{BUS}, Enabled, 65, 70\n"),
            format!("{BUS}, Disabled, 70, 70\n"),
            format!("{BUS}, Enabled, 70, 70\n"),
        ],
    );
    host.preset(
        "nvidia-smi",
        &[
            "-i",
            BUS,
            "--query-gpu=power.min_limit,power.max_limit",
            "--format=csv,noheader,nounits",
        ],
        FakeOutput::stdout("60, 64\n"),
    );
    let state = run(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(
        state["gpu_settings"]["restore"][0]["power_limit"]["reason"],
        "value_out_of_range"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][0]["persistence_mode"]["status"],
        "restored"
    );
    assert_eq!(writes(&host).len(), 1);
}

#[test]
fn readback_is_authoritative_even_when_both_setters_fail_after_applying() {
    use truenas_nvidia_driver_manager::host::Exit;
    for exit in [Exit::Code(1), Exit::TimedOut] {
        for applied in [true, false] {
            let host = scene();
            readings(
                &host,
                &[
                    format!("{BUS}, Enabled, 65, 70\n"),
                    format!("{BUS}, Disabled, 70, 70\n"),
                    format!(
                        "{BUS}, {}, {}, 70\n",
                        if applied { "Enabled" } else { "Disabled" },
                        if applied { 65 } else { 70 }
                    ),
                ],
            );
            let mut failure = FakeOutput::code(1);
            failure.exit = exit;
            host.preset("nvidia-smi", &["-i", BUS, "-pm", "1"], failure.clone());
            host.preset("nvidia-smi", &["-i", BUS, "-pl", "65"], failure);
            let state = run(&host);
            assert_eq!(state["status"], "SUCCEEDED");
            for item in ["persistence_mode", "power_limit"] {
                assert_eq!(
                    state["gpu_settings"]["restore"][0][item]["status"],
                    if applied {
                        "restored"
                    } else {
                        "could_not_restore"
                    }
                );
                if !applied {
                    assert_eq!(
                        state["gpu_settings"]["restore"][0][item]["reason"],
                        "command_failed"
                    );
                }
            }
            assert_eq!(count_queries(&host), 3);
        }
    }
}

#[test]
fn successful_setters_still_require_readable_matching_values() {
    for (after, reason) in [
        ("Disabled, 70, 70", "readback_mismatch"),
        ("[N/A], [N/A], 70", "value_unreadable"),
        ("missing", "gpu_not_found"),
        ("command failed", "command_failed"),
    ] {
        let host = scene();
        if after == "command failed" {
            host.preset_once("nvidia-smi", &QUERY, FakeOutput::code(1));
        } else if after == "missing" {
            reading(&host, "00000000:02:00.0, Disabled, 70, 70\n");
        } else {
            reading(&host, &format!("{BUS}, {after}\n"));
        }
        reading(&host, &format!("{BUS}, Disabled, 70, 70\n"));
        reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
        let record = restore_settings(&host, true);
        for item in ["persistence_mode", "power_limit"] {
            assert_eq!(record["restore"][0][item]["reason"], reason);
        }
    }
}

#[test]
fn snapshot_is_persisted_once_and_reused_by_a_recreated_context() {
    let host = scene();
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    let mut ctx = settings_ctx(&host);
    assert!(runner::gpu_settings::capture(&mut ctx));
    let snapshot = ctx.state.gpu_settings.clone();
    let mut resumed = settings_ctx(&host);
    resumed.state = match task_state::read(&host, &resumed.paths, ID) {
        truenas_nvidia_driver_manager::store::JsonRead::Ok(s) => s,
        other => panic!("{other:?}"),
    };
    assert!(runner::gpu_settings::capture(&mut resumed));
    assert_eq!(resumed.state.gpu_settings, snapshot);
    assert_eq!(count_queries(&host), 1);
}

#[test]
fn snapshot_failure_is_informational_but_unpersisted_snapshot_prevents_unload() {
    let host = scene();
    host.preset("nvidia-smi", &QUERY, FakeOutput::code(1));
    let state = run(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(state["gpu_settings"]["snapshot_error"], "command_failed");
    assert!(writes(&host).is_empty());

    let host = scene();
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    // Initial marker write lands; the snapshot write must fail before any unload.
    host.fail_rename_to_suffix_after(&format!("{ID}.json"), 2);
    let state = run(&host);
    assert_eq!(state["status"], "RUNNING");
    assert_eq!(host.count("rmmod"), 0);
    assert!(writes(&host).is_empty());
}

fn add_original(host: &FakeHost) {
    let paths = Paths::new(HOST_DATA_DIR);
    let row = paths.row_dir(&format!("{ID}-original"));
    let record = truenas_nvidia_driver_manager::drivers::Record {
        kind: RowKind::Original,
        version: "580.173.02".into(),
        sha256: sha256_hex(b"old driver"),
        size: 10,
        target_kernel: KERNEL.into(),
        created_at: 1,
        fingerprint: None,
        keep: Some(true),
        gpu_unlock_targets: Vec::new(),
        nvreg: Default::default(),
        original_of: Some(truenas_nvidia_driver_manager::drivers::OriginalOf {
            kernel: KERNEL.into(),
            truenas_version: TRUENAS_VERSION.into(),
        }),
    };
    host.put_file(
        row.join("nvidia.raw").to_str().unwrap(),
        b"old driver".to_vec(),
    );
    host.put_text(
        row.join("record.json").to_str().unwrap(),
        &json!(record).to_string(),
    );
    host.set_listing(
        row.join("nvidia.raw").to_str().unwrap(),
        &canonical_listing(KERNEL, "580.173.02"),
    );
}

#[test]
fn automatic_restore_reuses_the_pre_update_snapshot_only_after_its_check_passes() {
    for restore_passes in [true, false] {
        let host = scene();
        add_original(&host);
        readings(
            &host,
            &[
                format!("{BUS}, Enabled, 65, 70\n"),
                format!("{BUS}, Disabled, 70, 70\n"),
                format!("{BUS}, Enabled, 65, 70\n"),
            ],
        );
        let version_args = ["--query-gpu=driver_version", "--format=csv,noheader"];
        if restore_passes {
            host.preset_once("nvidia-smi", &version_args, FakeOutput::stdout("wrong\n"));
        } else {
            host.preset("nvidia-smi", &version_args, FakeOutput::stdout("wrong\n"));
        }
        let state = run(&host);
        assert_eq!(state["checks"].as_array().unwrap().len(), 2);
        assert_eq!(state["checks"][0]["passed"], false);
        assert_eq!(state["checks"][1]["passed"], restore_passes);
        assert_eq!(
            state["status"],
            if restore_passes {
                "STOCK_RESTORED"
            } else {
                "FAILED"
            }
        );
        assert_eq!(state["gpu_settings"]["snapshot"][0]["power_limit"], "65");
        assert_eq!(count_queries(&host), if restore_passes { 3 } else { 1 });
        assert_eq!(writes(&host).len(), if restore_passes { 2 } else { 0 });
        if restore_passes {
            assert_eq!(
                state["gpu_settings"]["restore"][0]["power_limit"]["status"],
                "restored"
            );
        } else {
            assert_eq!(
                state["gpu_settings"]["skipped_reason"],
                "driver_not_confirmed"
            );
        }
    }
}

#[test]
fn multiple_gpus_use_pci_identity_and_never_copy_one_cards_values_to_another() {
    let host = scene();
    let bus2 = "00000000:0a:00.0";
    readings(
        &host,
        &[
            "0000:01:00.0, Enabled, 65.50, 70\n0000:0A:00.0, Disabled, 150, 200\n".into(),
            format!("{bus2}, Disabled, 150, 200\n{BUS}, Disabled, 70, 70\n"),
            format!("{BUS}, Enabled, 65.5, 70\n{bus2}, Disabled, 150, 200\n"),
        ],
    );
    let state = run(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(state["gpu_settings"]["restore"][1]["pci_bus_id"], bus2);
    assert_eq!(
        state["gpu_settings"]["restore"][1]["power_limit"]["status"],
        "already_matched"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][1]["persistence_mode"]["status"],
        "not_needed"
    );
    assert_eq!(
        writes(&host),
        vec![
            vec!["nvidia-smi", "-i", BUS, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS, "-pl", "65.5"]
        ]
    );
}

#[test]
fn snapshot_lands_before_the_first_unload_and_host_commands_use_host_namespace() {
    let host = scene();
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    let gate = host.set_gate("rmmod", &["nvidia"]);
    let worker = host.clone();
    let join = std::thread::spawn(move || run(&worker));
    let blocked = gate.wait_blocked(&join);
    let before = host.file_text(Paths::new(HOST_DATA_DIR).state(ID).to_str().unwrap());
    gate.release();
    join.join().unwrap();
    assert!(blocked);
    let before: Value = serde_json::from_str(&before.unwrap()).unwrap();
    assert_eq!(before["gpu_settings"]["snapshot"][0]["power_limit"], "65");
    for command in host.commands().iter().filter(|c| c.program == "nvidia-smi") {
        assert_eq!(command.at, truenas_nvidia_driver_manager::host::At::Host);
    }
}

#[test]
fn malformed_query_or_unreadable_current_does_not_write_or_decide_task_success() {
    for text in [
        "broken",
        "0000:01:00.8, Enabled, 65, 70",
        "0000:01:00.0, Enabled, 65, 70\n00000000:01:00.0, Enabled, 65, 70",
    ] {
        let host = scene();
        reading(&host, text);
        let state = run(&host);
        assert_eq!(state["status"], "SUCCEEDED");
        assert_eq!(state["gpu_settings"]["snapshot_error"], "value_unreadable");
        assert!(writes(&host).is_empty());
    }
    let host = scene();
    host.preset_once("nvidia-smi", &QUERY, FakeOutput::code(1));
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    let record = restore_settings(&host, true);
    assert_eq!(
        record["restore"][0]["power_limit"]["reason"],
        "command_failed"
    );
    assert!(writes(&host).is_empty());
}

#[test]
fn untrusted_persisted_settings_cannot_become_host_command_arguments() {
    use truenas_nvidia_driver_manager::store::Validate;
    let host = scene();
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    let mut ctx = settings_ctx(&host);
    assert!(runner::gpu_settings::capture(&mut ctx));
    let valid = json!(ctx.state);
    for (field, value) in [
        ("pci_bus_id", "-q"),
        ("power_limit", "65;bad"),
        ("power_limit", "NaN"),
        ("power_limit", "-1"),
        ("power_limit", "65.0000"),
    ] {
        let mut altered = valid.clone();
        altered["gpu_settings"]["snapshot"][0][field] = json!(value);
        let state: TaskState = serde_json::from_value(altered).unwrap();
        assert!(state.validate().is_err(), "{field}: {value}");
    }
    let mut duplicate = ctx.state.clone();
    let gpu = duplicate.gpu_settings.as_ref().unwrap().snapshot[0].clone();
    duplicate.gpu_settings.as_mut().unwrap().snapshot.push(gpu);
    assert!(duplicate.validate().is_err());
}

#[test]
fn power_only_restore_checks_already_matching_persistence_again_and_handles_range_query_failure() {
    for enabled in [true, false] {
        let host = scene();
        let persistence = if enabled { "Enabled" } else { "Disabled" };
        readings(
            &host,
            &[
                format!("{BUS}, {persistence}, 65, 70\n"),
                format!("{BUS}, {persistence}, 70, 70\n"),
                format!("{BUS}, {persistence}, 65, 70\n"),
            ],
        );
        host.preset(
            "nvidia-smi",
            &[
                "-i",
                BUS,
                "--query-gpu=power.min_limit,power.max_limit",
                "--format=csv,noheader,nounits",
            ],
            FakeOutput::stdout("60, 70").with_code(1),
        );
        let record = restore_settings(&host, true);
        assert_eq!(record["restore"][0]["power_limit"]["status"], "restored");
        assert_eq!(
            record["restore"][0]["persistence_mode"]["status"],
            if enabled {
                "already_matched"
            } else {
                "not_needed"
            }
        );
        assert_eq!(
            writes(&host),
            vec![vec!["nvidia-smi", "-i", BUS, "-pl", "65"]]
        );
    }
}

#[test]
fn finishing_without_a_snapshot_and_repeated_finishing_do_not_repeat_actions() {
    let host = scene();
    let mut ctx = settings_ctx(&host);
    record_unload(&mut ctx);
    runner::gpu_settings::finish(&mut ctx, false);
    assert!(ctx.state.gpu_settings.is_none());
    let mut ctx = settings_ctx(&host);
    reading(&host, &format!("{BUS}, Disabled, 70, 70\n"));
    assert!(runner::gpu_settings::capture(&mut ctx));
    record_unload(&mut ctx);
    runner::gpu_settings::finish(&mut ctx, true);
    let record = ctx.state.gpu_settings.clone();
    runner::gpu_settings::finish(&mut ctx, true);
    assert_eq!(ctx.state.gpu_settings, record);
    assert_eq!(count_queries(&host), 1);
}

#[test]
fn stopped_before_any_unload_preserves_settings_without_a_restore_skip() {
    let host = scene();
    host.open_device("nvidia");
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    let state = run(&host);
    assert_eq!(state["error"]["code"], "GPU_IN_USE");
    assert_eq!(host.count("rmmod"), 0);
    assert_eq!(state["gpu_settings"]["skipped_reason"], Value::Null);
    assert!(state["gpu_settings"]["restore"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(writes(&host).is_empty());
}

#[test]
fn unsupported_snapshot_items_need_no_restoration_or_warning() {
    let host = scene();
    reading(
        &host,
        &format!("{BUS}, [Not Supported], [N/A], [Not Supported]\n"),
    );
    let state = run(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    for item in ["persistence_mode", "power_limit"] {
        assert_eq!(
            state["gpu_settings"]["restore"][0][item]["status"],
            "not_needed"
        );
        assert_eq!(
            state["gpu_settings"]["restore"][0][item]["reason"],
            Value::Null
        );
    }
    assert_eq!(count_queries(&host), 1);
    assert!(writes(&host).is_empty());
}

#[test]
fn first_install_with_no_loaded_driver_does_not_capture_settings() {
    let host = scene();
    host.unload_module("nvidia");
    host.preset("nvidia-smi", &QUERY, FakeOutput::code(9));
    let state = run(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(state["loaded_version_start"], json!({"not_loaded": true}));
    assert_eq!(count_queries(&host), 0);
    assert_eq!(state.get("gpu_settings"), None);
    assert!(writes(&host).is_empty());
}

#[test]
fn no_devices_query_is_nothing_to_save_while_other_errors_are_logged_truthfully() {
    for output in [
        FakeOutput::stdout("No devices were found\n").with_code(6),
        FakeOutput::code(6).with_stderr("No devices were found\n"),
    ] {
        let host = scene();
        host.preset("nvidia-smi", &QUERY, output);
        let state = run(&host);
        assert_eq!(state["status"], "SUCCEEDED");
        assert_eq!(state["gpu_settings"]["snapshot_error"], Value::Null);
        assert!(state["gpu_settings"]["snapshot"]
            .as_array()
            .unwrap()
            .is_empty());
        assert!(writes(&host).is_empty());
    }
    let host = scene();
    host.preset(
        "nvidia-smi",
        &QUERY,
        FakeOutput::code(9).with_stderr("NVML read failed"),
    );
    let state = run(&host);
    assert_eq!(state["gpu_settings"]["snapshot_error"], "command_failed");
    let logs = host
        .file_text(Paths::new(HOST_DATA_DIR).state_log(ID).to_str().unwrap())
        .unwrap();
    let keys: Vec<_> = logs
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["key"].clone())
        .collect();
    assert!(
        keys.contains(&json!("log.gpu_settings_snapshot_failed")),
        "{logs}"
    );
    assert!(
        !keys.contains(&json!("log.gpu_settings_snapshot")),
        "{logs}"
    );
}

#[test]
fn a_failure_after_unloading_before_any_check_reports_an_unconfirmed_driver() {
    let host = scene();
    reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
    host.fail_write(RW_TMP_PATH);
    let state = run(&host);
    assert_eq!(state["status"], "FAILED");
    assert_eq!(state["error"]["code"], "WRITE_FAILED");
    assert!(state["checks"].as_array().unwrap().is_empty());
    assert!(!state["replace"][0]["unloaded"]
        .as_array()
        .unwrap()
        .is_empty());
    assert_eq!(
        state["gpu_settings"]["skipped_reason"],
        "driver_not_confirmed"
    );
    assert!(writes(&host).is_empty());
}

#[test]
fn unreadable_old_items_do_not_hide_restoration_of_the_other_item() {
    for (before, now, after, persistence, power, option) in [
        (
            "[Not Supported], 65, 70",
            "Disabled, 70, 70",
            "Disabled, 65, 70",
            "not_needed",
            "restored",
            "-pl",
        ),
        (
            "Enabled, [N/A], 70",
            "Disabled, [N/A], 70",
            "Enabled, [N/A], 70",
            "restored",
            "not_needed",
            "-pm",
        ),
    ] {
        let host = scene();
        readings(
            &host,
            &[
                format!("{BUS}, {before}\n"),
                format!("{BUS}, {now}\n"),
                format!("{BUS}, {after}\n"),
            ],
        );
        let state = run(&host);
        assert_eq!(state["status"], "SUCCEEDED");
        assert_eq!(
            state["gpu_settings"]["restore"][0]["persistence_mode"]["status"],
            persistence
        );
        assert_eq!(
            state["gpu_settings"]["restore"][0]["power_limit"]["status"],
            power
        );
        let applied = writes(&host);
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0][3], option);
    }
    let host = scene();
    reading(&host, &format!("{BUS}, Disabled, 65, [Not Supported]\n"));
    let state = run(&host);
    assert_eq!(
        state["gpu_settings"]["restore"][0]["power_limit"]["status"],
        "not_needed"
    );
    assert_eq!(count_queries(&host), 1);
}

#[test]
fn a_confirmed_correction_unload_also_requires_a_passing_driver_check() {
    for waiting in [false, true] {
        let host = scene();
        reading(&host, &format!("{BUS}, Enabled, 65, 70\n"));
        let mut ctx = settings_ctx(&host);
        assert!(runner::gpu_settings::capture(&mut ctx));
        ctx.state.replace.push(serde_json::from_value(json!({
            "pass": "update", "unloaded": [], "reloaded": [],
            "module_correction": {
                "trigger": "version_mismatch", "expected": "580.178.04", "version_before": {"value": "580.173.02"},
                "modules_before": ["nvidia"],
                "unloads": if waiting { json!([]) } else { json!([{"module": "nvidia", "exit": {"code": 0}, "reason": null}]) },
                "waits": if waiting { json!([{"module": "nvidia", "waited_ms": 200, "retries": 1, "result": "unloaded"}]) } else { json!([]) },
                "reloaded": [], "stop_reason": null, "version_after": null,
            }
        })).unwrap());
        runner::gpu_settings::finish(&mut ctx, false);
        assert_eq!(
            ctx.state.gpu_settings.unwrap().skipped_reason.as_deref(),
            Some("driver_not_confirmed")
        );
        assert!(writes(&host).is_empty());
    }
}
