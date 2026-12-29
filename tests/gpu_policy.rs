//! Persistent headless GPU policy tests across storage recovery, architecture/range gates,
//! container startup, driver swap/restore, and authenticated HTTP APIs.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::*;
use serde_json::{json, Value};
use tower::ServiceExt;
use truenas_nvidia_driver_manager::codes::*;
use truenas_nvidia_driver_manager::host::{At, Cmd, Exit, Host};
use truenas_nvidia_driver_manager::runner;
use truenas_nvidia_driver_manager::settings::Settings;
use truenas_nvidia_driver_manager::startup::StartupProblem;
use truenas_nvidia_driver_manager::store::{self, JsonRead, Paths};
use truenas_nvidia_driver_manager::task_state::gpu_settings::{
    ClockRange, GpuPolicyEntry, GpuPolicyFile,
};
use truenas_nvidia_driver_manager::task_state::{
    self, Pass, Phase, PlanSource, ReplaceRecord, Rootfs, RowKind, Status,
};
use truenas_nvidia_driver_manager::{log, web};

const TASK_ID: &str = "20260928T101530Z-3f9a0c12";
const BUS1: &str = "00000000:01:00.0";
const BUS2: &str = "00000000:0a:00.0";

const CAP_QUERY: [&str; 2] = [
    "--query-gpu=pci.bus_id,compute_cap,persistence_mode,power.limit,power.default_limit,power.min_limit,power.max_limit,clocks.current.graphics,clocks.max.graphics,clocks.current.memory,clocks.max.memory,name",
    "--format=csv,noheader,nounits",
];

const LEGACY_CAP_QUERY: [&str; 2] = [
    "--query-gpu=pci.bus_id,persistence_mode,power.limit,power.default_limit,power.min_limit,power.max_limit,clocks.current.graphics,clocks.max.graphics,clocks.current.memory,clocks.max.memory,name",
    "--format=csv,noheader,nounits",
];

const SNAPSHOT_QUERY: [&str; 2] = [
    "--query-gpu=pci.bus_id,persistence_mode,power.limit,power.default_limit",
    "--format=csv,noheader,nounits",
];

static LOG_LOCK: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

#[allow(clippy::too_many_arguments)]
fn cap_row(
    bus: &str,
    cc: &str,
    pm: &str,
    pl: &str,
    default_pl: &str,
    min_pl: &str,
    max_pl: &str,
    cur_gr: &str,
    max_gr: &str,
    cur_mem: &str,
    max_mem: &str,
    name: &str,
) -> String {
    format!(
        "{bus}, {cc}, {pm}, {pl}, {default_pl}, {min_pl}, {max_pl}, {cur_gr}, {max_gr}, {cur_mem}, {max_mem}, {name}\n"
    )
}

fn preset_caps(host: &FakeHost, rows: &[String]) {
    for row in rows.iter().rev() {
        host.preset_once("nvidia-smi", &CAP_QUERY, FakeOutput::stdout(row));
    }
}

fn smi_writes(host: &FakeHost) -> Vec<Vec<String>> {
    host.argv_log()
        .into_iter()
        .filter(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && a.iter().any(|s| {
                    matches!(
                        s.as_str(),
                        "-pm" | "-pl" | "-lgc" | "-rgc" | "-lmc" | "-rmc"
                    )
                })
        })
        .collect()
}

fn put_policy(host: &FakeHost, root: &str, value: &Value) {
    let path = Paths::new(root).gpu_policy();
    host.mkdir(path.parent().unwrap().to_str().unwrap());
    host.put_text(path.to_str().unwrap(), &value.to_string());
}

fn runner_scene() -> FakeHost {
    let host = FakeHost::new();
    host.remove_mount("/usr");
    host.add_mount("tank/ROOT/default/usr", "/usr", "zfs", "ro");
    host.put_file(CANONICAL_PATH, b"old driver".to_vec());
    host.put_link("/run/extensions/nvidia.raw", CANONICAL_PATH);
    host.load_module("nvidia", 0, &[]);
    let paths = Paths::new(HOST_DATA_DIR);
    let row_id = format!("{TASK_ID}-build");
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
        &task_state::new_state(TASK_ID, 1, plan, Phase::ReadLoadedVersion),
    )
    .unwrap();
    host
}

fn add_original(host: &FakeHost) {
    let paths = Paths::new(HOST_DATA_DIR);
    let row = paths.row_dir(&format!("{TASK_ID}-original"));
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

fn run_task(host: &FakeHost) -> Value {
    let _scope = host.enter_runner_scope();
    let _ = runner::run_with(Arc::new(host.clone()), Paths::new(HOST_DATA_DIR), TASK_ID);
    serde_json::from_str(
        &host
            .file_text(Paths::new(HOST_DATA_DIR).state(TASK_ID).to_str().unwrap())
            .unwrap(),
    )
    .unwrap()
}

fn healthy_web_host() -> FakeHost {
    let host = default_host();
    prime_canonical(&host, "580.173.02");
    host.set_docker_inspect(&inspect_json("runc", &[(HOST_DATA_DIR, "/var/lib/nvm")]));
    host
}

async fn serve_and_capture_logs(host: FakeHost, mut set: Settings) -> Vec<Value> {
    set.port = 0;
    let root = std::env::temp_dir().join(format!("nvm-gpu-policy-{}", store::random_hex(8)));
    std::fs::create_dir(&root).unwrap();
    let sink = SharedBuf::default();
    log::set_sink(Box::new(sink.clone()));
    let task = tokio::spawn(web::serve_with(set, Arc::new(host.clone()), root.clone()));
    for _ in 0..600 {
        let text = String::from_utf8_lossy(&sink.0.lock().unwrap()).into_owned();
        if text.contains("\"event\":\"listening\"") || task.is_finished() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let raw = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
    task.abort();
    let _ = task.await;
    log::set_sink(Box::new(std::io::sink()));
    let _ = std::fs::remove_dir_all(&root);
    host.assert_red_lines();
    assert!(raw.is_ascii(), "docker logs must remain ASCII: {raw}");
    raw.lines()
        .map(|l| serde_json::from_str(l).expect("valid json log"))
        .collect()
}

async fn raw_request(
    app: &TestApp,
    method: Method,
    uri: &str,
    body: Vec<u8>,
    extra: &[(header::HeaderName, &str)],
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut builder = Request::builder()
        .method(method)
        .uri(uri)
        .header(header::HOST, "nas.example:8199");
    let mut saw_token = false;
    let mut session_cookie = None;
    for (name, value) in extra {
        if *name == header::COOKIE {
            session_cookie = value
                .split(';')
                .map(str::trim)
                .find_map(|part| part.strip_prefix("nvm_session=").map(str::to_string));
        }
        if name.as_str().eq_ignore_ascii_case("x-nvm-token") {
            saw_token = true;
        }
        builder = builder.header(name, *value);
    }
    if !saw_token {
        if let Some(cookie) = session_cookie {
            if let Some(token) = token_for(&cookie) {
                builder = builder.header("x-nvm-token", token);
            }
        }
    }
    let req = builder.body(Body::from(body)).unwrap();
    let res = app.router.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let headers = res.headers().clone();
    let bytes = axum::body::to_bytes(res.into_body(), 10 * 1024 * 1024)
        .await
        .unwrap_or_default();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (status, headers, value)
}

// ---- AC-2: Persistence, atomic recovery & corruption fail-closed ------------

#[test]
fn policy_storage_recovers_protected_bytes_and_cleans_leftovers_without_touching_startup_check() {
    let host = default_host();
    let paths = Paths::new(CONTAINER_DATA_DIR);
    store::prepare_dirs(&host, &paths).unwrap();

    let mut old_policy = GpuPolicyFile::default();
    old_policy.gpus.insert(
        BUS1.into(),
        GpuPolicyEntry {
            persistence_mode: Some(true),
            power_limit_watts: Some("250".into()),
            gpu_locked_clocks_mhz: Some(ClockRange { min: 0, max: 2100 }),
            memory_locked_clocks_mhz: Some(ClockRange {
                min: 5000,
                max: 10501,
            }),
        },
    );
    let old_bytes = serde_json::to_vec(&old_policy).unwrap();
    let mut new_policy = GpuPolicyFile::default();
    new_policy.gpus.insert(
        BUS1.into(),
        GpuPolicyEntry {
            persistence_mode: Some(false),
            ..Default::default()
        },
    );
    let new_bytes = serde_json::to_vec(&new_policy).unwrap();

    // Simulate an interrupted publish that left protected recovery bytes and a temp leftover.
    host.put_file(paths.gpu_policy().to_str().unwrap(), new_bytes);
    let rec = paths
        .manager()
        .join(format!(".gpu-policy.json.recovery-{}", "a".repeat(16)));
    host.put_file(rec.to_str().unwrap(), old_bytes.clone());
    let tmp = paths
        .manager()
        .join(format!(".gpu-policy.json.tmp-{}", "b".repeat(16)));
    host.put_text(tmp.to_str().unwrap(), "half-written");
    host.put_text(paths.startup_check().to_str().unwrap(), "keep-me");

    // read_json_recovering returns the protected old bytes while the recovery copy exists.
    match store::read_json_recovering::<GpuPolicyFile>(&host, &paths.gpu_policy()) {
        JsonRead::Ok(loaded) => assert_eq!(loaded, old_policy),
        other => panic!("expected recovered old policy, got {other:?}"),
    }

    // clean_leftovers flushes the recovery bytes back to gpu-policy.json, removes tmp,
    // and leaves .startup-check untouched.
    store::clean_leftovers(&host, &paths).unwrap();
    assert!(!host.exists(rec.to_str().unwrap()));
    assert!(!host.exists(tmp.to_str().unwrap()));
    assert!(host.exists(paths.startup_check().to_str().unwrap()));
    assert_eq!(
        host.file(paths.gpu_policy().to_str().unwrap()).unwrap(),
        old_bytes
    );
}

#[test]
fn malformed_policy_files_fail_closed_and_reject_excluded_fields() {
    let host = default_host();
    let paths = Paths::new(CONTAINER_DATA_DIR);
    store::prepare_dirs(&host, &paths).unwrap();
    assert!(matches!(
        store::read_json_recovering::<GpuPolicyFile>(&host, &paths.gpu_policy()),
        JsonRead::Missing
    ));

    let cases: Vec<(&str, &str)> = vec![
        ("truncated", "{\"gpus\":"),
        ("not-json", "not json"),
        ("unknown-fan", r#"{"gpus":{},"fan_speed":80}"#),
        ("unknown-keylase", r#"{"gpus":{},"keylase_patch":true}"#),
        (
            "unknown-entry-vf",
            r#"{"gpus":{"00000000:01:00.0":{"vf_curve_offset":50}}}"#,
        ),
        (
            "non-canonical-bus",
            r#"{"gpus":{"0000:01:00.0":{"persistence_mode":true}}}"#,
        ),
        ("flag-bus", r#"{"gpus":{"-q":{"persistence_mode":true}}}"#),
        (
            "bad-power-zero",
            r#"{"gpus":{"00000000:01:00.0":{"power_limit_watts":"0"}}}"#,
        ),
        (
            "bad-power-shell",
            r#"{"gpus":{"00000000:01:00.0":{"power_limit_watts":"65;id"}}}"#,
        ),
        (
            "bad-clock-min-gt-max",
            r#"{"gpus":{"00000000:01:00.0":{"gpu_locked_clocks_mhz":{"min":2000,"max":1500}}}}"#,
        ),
        (
            "bad-clock-zero-max",
            r#"{"gpus":{"00000000:01:00.0":{"memory_locked_clocks_mhz":{"min":0,"max":0}}}}"#,
        ),
        (
            "bad-clock-too-high",
            r#"{"gpus":{"00000000:01:00.0":{"gpu_locked_clocks_mhz":{"min":0,"max":100001}}}}"#,
        ),
    ];
    for (label, text) in cases {
        host.put_text(paths.gpu_policy().to_str().unwrap(), text);
        let read = store::read_json_recovering::<GpuPolicyFile>(&host, &paths.gpu_policy());
        let key = store::state_read_error_key(&read);
        if label == "truncated" {
            assert_eq!(key, Some("incomplete"), "{label}: {read:?}");
        } else {
            assert_eq!(key, Some("invalid"), "{label}: {read:?}");
        }
    }

    // Over MAX_POLICY_GPUS entries is rejected.
    let mut big = serde_json::Map::new();
    for i in 0..=MAX_POLICY_GPUS {
        big.insert(
            format!("00000000:{i:02x}:00.0"),
            json!({"persistence_mode": true}),
        );
    }
    host.put_text(
        paths.gpu_policy().to_str().unwrap(),
        &json!({"gpus": big}).to_string(),
    );
    let read = store::read_json_recovering::<GpuPolicyFile>(&host, &paths.gpu_policy());
    assert_eq!(store::state_read_error_key(&read), Some("invalid"));
}

// ---- AC-3 & AC-4: Architecture gates, 470 fallback, range, ordering, readback

#[tokio::test]
async fn apply_enforces_architecture_gates_range_checks_order_and_readback() {
    let _guard = LOG_LOCK.read().await;
    // 1. Ampere+ GPU: all 4 controls applied in order (-pm, -pl, -lgc, -lmc), comma in name parsed.
    let host = default_host();
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1,
                "8.9",
                "Disabled",
                "450.00",
                "450.00",
                "150.00",
                "450.00",
                "210",
                "3105",
                "405",
                "10501",
                "NVIDIA GeForce RTX 4090, Founder",
            ),
            cap_row(
                BUS1,
                "8.9",
                "Enabled",
                "250.00",
                "450.00",
                "150.00",
                "450.00",
                "1800",
                "3105",
                "5000",
                "10501",
                "NVIDIA GeForce RTX 4090, Founder",
            ),
        ],
    );
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "persistence_mode": true,
                    "power_limit_watts": "250",
                    "gpu_locked_clocks_mhz": {"min": 0, "max": 2100},
                    "memory_locked_clocks_mhz": {"min": 5000, "max": 10501}
                }
            }
        }),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["live"]["value"][0]["name"],
        "NVIDIA GeForce RTX 4090, Founder"
    );
    let res = &body["results"][0];
    assert_eq!(res["persistence_mode"]["status"], "applied");
    assert_eq!(res["power_limit"]["status"], "applied");
    assert_eq!(res["gpu_locked_clocks"]["status"], "applied");
    assert_eq!(res["memory_locked_clocks"]["status"], "applied");
    assert_eq!(
        smi_writes(&app.host),
        vec![
            vec!["nvidia-smi", "-i", BUS1, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS1, "-pl", "250"],
            vec!["nvidia-smi", "-i", BUS1, "-lgc", "0,2100"],
            vec!["nvidia-smi", "-i", BUS1, "-lmc", "5000,10501"],
        ]
    );
    for cmd in app
        .host
        .commands()
        .iter()
        .filter(|c| c.program == "nvidia-smi")
    {
        assert_eq!(cmd.at, At::Host);
    }

    // 2. Pascal (6.1): -pm and -pl apply; -lgc and -lmc rejected as unsupported_architecture before exec.
    let host = default_host();
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "6.1", "Disabled", "180", "180", "90", "200", "139", "1911", "405", "5005",
                "GTX 1080",
            ),
            cap_row(
                BUS1, "6.1", "Enabled", "150", "180", "90", "200", "139", "1911", "405", "5005",
                "GTX 1080",
            ),
        ],
    );
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "persistence_mode": true,
                    "power_limit_watts": "150",
                    "gpu_locked_clocks_mhz": {"min": 0, "max": 1600},
                    "memory_locked_clocks_mhz": {"min": 405, "max": 5000}
                }
            }
        }),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["persistence_mode"]["status"], "applied");
    assert_eq!(body["results"][0]["power_limit"]["status"], "applied");
    assert_eq!(
        body["results"][0]["gpu_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "unsupported_architecture"})
    );
    assert_eq!(
        body["results"][0]["memory_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "unsupported_architecture"})
    );
    assert_eq!(
        smi_writes(&app.host),
        vec![
            vec!["nvidia-smi", "-i", BUS1, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS1, "-pl", "150"],
        ]
    );

    // 3. Turing (7.5): -lgc succeeds; -lmc rejected as unsupported_architecture before exec.
    let host = default_host();
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "7.5", "Enabled", "200", "200", "100", "250", "300", "2100", "405", "7000",
                "RTX 2080",
            ),
            cap_row(
                BUS1, "7.5", "Enabled", "200", "200", "100", "250", "1500", "2100", "405", "7000",
                "RTX 2080",
            ),
        ],
    );
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "gpu_locked_clocks_mhz": {"min": 1200, "max": 1800},
                    "memory_locked_clocks_mhz": {"min": 5000, "max": 7000}
                }
            }
        }),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["gpu_locked_clocks"]["status"], "applied");
    assert_eq!(
        body["results"][0]["memory_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "unsupported_architecture"})
    );
    assert_eq!(
        smi_writes(&app.host),
        vec![vec!["nvidia-smi", "-i", BUS1, "-lgc", "1200,1800"]]
    );

    // 4. Legacy 470 driver fallback when compute_cap is not a valid query field.
    let host = default_host();
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::code(2).with_stderr("Field \"compute_cap\" is not a valid field to query.\n"),
    );
    host.preset_once(
        "nvidia-smi",
        &LEGACY_CAP_QUERY,
        FakeOutput::stdout(&format!(
            "{BUS1}, Enabled, 120, 150, 80, 180, 300, 1200, 405, 3000, Quadro K6000\n"
        )),
    );
    host.preset_once(
        "nvidia-smi",
        &LEGACY_CAP_QUERY,
        FakeOutput::stdout(&format!(
            "{BUS1}, Disabled, 150, 150, 80, 180, 300, 1200, 405, 3000, Quadro K6000\n"
        )),
    );
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "persistence_mode": true,
                    "power_limit_watts": "120",
                    "gpu_locked_clocks_mhz": {"min": 0, "max": 1000}
                }
            }
        }),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["results"][0]["persistence_mode"]["status"], "applied");
    assert_eq!(body["results"][0]["power_limit"]["status"], "applied");
    assert_eq!(
        body["results"][0]["gpu_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "value_unreadable"})
    );
    assert_eq!(
        smi_writes(&app.host),
        vec![
            vec!["nvidia-smi", "-i", BUS1, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS1, "-pl", "120"],
        ]
    );
}

#[tokio::test]
async fn clock_lock_failures_are_never_falsely_promoted_and_out_of_range_stops_before_exec() {
    let _guard = LOG_LOCK.read().await;
    // Failed -lgc (exit 1) while idle clock is 210 MHz (inside [0, 2100]) MUST remain command_failed.
    let host = default_host();
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
        ],
    );
    host.preset(
        "nvidia-smi",
        &["-i", BUS1, "-lgc", "0,2100"],
        FakeOutput::code(1).with_stderr("Insufficient Permissions"),
    );
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "power_limit_watts": "149.999",
                    "gpu_locked_clocks_mhz": {"min": 0, "max": 2100},
                    "memory_locked_clocks_mhz": {"min": 0, "max": 12000}
                }
            }
        }),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["results"][0]["power_limit"],
        json!({"status": "could_not_apply", "reason": "value_out_of_range"})
    );
    assert_eq!(
        body["results"][0]["gpu_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "command_failed"})
    );
    assert_eq!(
        body["results"][0]["memory_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "value_out_of_range"})
    );
    // Out-of-range -pl and -lmc were never invoked.
    assert_eq!(
        smi_writes(&app.host),
        vec![vec!["nvidia-smi", "-i", BUS1, "-lgc", "0,2100"]]
    );

    // Succeeding -lgc (exit 0) with readback outside [min, max] MUST report readback_mismatch.
    let host = default_host();
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "2500", "3105", "405", "10501",
                "RTX 4090",
            ),
        ],
    );
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "gpu_locked_clocks_mhz": {"min": 1200, "max": 1800},
                    "memory_locked_clocks_mhz": {"min": 5000, "max": 10501}
                }
            }
        }),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["results"][0]["gpu_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "readback_mismatch"})
    );
    assert_eq!(
        body["results"][0]["memory_locked_clocks"],
        json!({"status": "could_not_apply", "reason": "readback_mismatch"})
    );
}

// ---- AC-5: Container startup application & failure isolation ----------------

#[tokio::test]
async fn startup_applies_saved_policy_once_and_isolates_failures() {
    let _guard = LOG_LOCK.write().await;

    // 1. Fresh install (no policy file): zero nvidia-smi calls and zero policy logs.
    let host = healthy_web_host();
    let lines = serve_and_capture_logs(host.clone(), settings()).await;
    assert!(lines.iter().any(|l| l["event"] == "listening"));
    assert!(smi_writes(&host).is_empty());
    assert!(!lines
        .iter()
        .any(|l| l["event"].as_str().unwrap_or("").starts_with("gpu_policy")));

    // 2. Partial multi-GPU failure: BUS1 applies cleanly, BUS2 missing; server still listens and logs reason object.
    let host = healthy_web_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {"persistence_mode": true, "power_limit_watts": "250"},
                BUS2: {"persistence_mode": true}
            }
        }),
    );
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
        ],
    );
    let lines = serve_and_capture_logs(host.clone(), settings()).await;
    assert!(lines.iter().any(|l| l["event"] == "listening"));
    assert_eq!(
        smi_writes(&host),
        vec![
            vec!["nvidia-smi", "-i", BUS1, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS1, "-pl", "250"],
        ]
    );
    let fail = lines
        .iter()
        .find(|l| l["event"] == "gpu_policy_apply_failed")
        .expect("startup partial failure logged");
    assert!(fail["reason"]["key"].is_string());
    assert!(fail["reason"]["params"].is_object());

    // 3. Corrupt policy file: logs gpu_policy_unreadable with reason object, 0 writes, server listens.
    let host = healthy_web_host();
    host.mkdir("/var/lib/nvm/manager");
    host.put_text("/var/lib/nvm/manager/gpu-policy.json", "{corrupt");
    let lines = serve_and_capture_logs(host.clone(), settings()).await;
    assert!(lines.iter().any(|l| l["event"] == "listening"));
    assert!(smi_writes(&host).is_empty());
    let unreadable = lines
        .iter()
        .find(|l| l["event"] == "gpu_policy_unreadable")
        .expect("corrupt policy logged");
    assert!(unreadable["reason"]["key"].is_string());
    assert!(unreadable["reason"]["params"].is_object());

    // 4. !pid_host_ok: zero writes, server still listens.
    let host = healthy_web_host();
    host.set_same_namespace(true);
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({"gpus": {BUS1: {"persistence_mode": true}}}),
    );
    let lines = serve_and_capture_logs(host.clone(), settings()).await;
    assert!(lines.iter().any(|l| l["event"] == "listening"));
    assert!(smi_writes(&host).is_empty());

    // 5. Active running task: skips startup apply with gpu_policy_skipped, zero writes.
    let host = healthy_web_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({"gpus": {BUS1: {"persistence_mode": true}}}),
    );
    write_state(&host, TASK_ID, Status::Running, Some(Phase::Write));
    host.set_unit(TASK_ID, "active", "running", "success", 0);
    let lines = serve_and_capture_logs(host.clone(), settings()).await;
    assert!(lines.iter().any(|l| l["event"] == "listening"));
    assert!(smi_writes(&host).is_empty());
    assert!(lines.iter().any(|l| l["event"] == "gpu_policy_skipped"));
}

// ---- AC-6: Post-swap / post-restore precedence & failure isolation ----------

#[test]
fn post_swap_applies_policy_with_snapshot_fallback_and_never_fails_verified_task() {
    // BUS1 has saved policy overriding power & adding clocks; BUS2 has no policy and falls back to snapshot.
    let host = runner_scene();
    put_policy(
        &host,
        HOST_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "persistence_mode": true,
                    "power_limit_watts": "250",
                    "gpu_locked_clocks_mhz": {"min": 0, "max": 2100},
                    "memory_locked_clocks_mhz": {"min": 5000, "max": 10501}
                }
            }
        }),
    );
    host.preset_once(
        "nvidia-smi",
        &SNAPSHOT_QUERY,
        FakeOutput::stdout(&format!(
            "{BUS1}, Disabled, 300, 450\n{BUS2}, Enabled, 120, 200\n"
        )),
    );
    let before_caps = format!(
        "{}{}",
        cap_row(
            BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090"
        ),
        cap_row(
            BUS2, "7.5", "Disabled", "200", "200", "100", "250", "300", "2100", "405", "7000",
            "RTX 2080"
        ),
    );
    let after_caps = format!(
        "{}{}",
        cap_row(
            BUS1, "8.9", "Enabled", "250", "450", "150", "450", "1800", "3105", "5000", "10501",
            "RTX 4090"
        ),
        cap_row(
            BUS2, "7.5", "Enabled", "120", "200", "100", "250", "300", "2100", "405", "7000",
            "RTX 2080"
        ),
    );
    preset_caps(&host, &[before_caps, after_caps]);

    let state = run_task(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(
        state["gpu_settings"]["restore"][0]["pci_bus_id"],
        json!(BUS1)
    );
    assert_eq!(
        state["gpu_settings"]["restore"][0]["persistence_mode"]["status"],
        "restored"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][0]["power_limit"]["status"],
        "restored"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][0]["gpu_locked_clocks"]["status"],
        "restored"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][0]["memory_locked_clocks"]["status"],
        "restored"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][1]["pci_bus_id"],
        json!(BUS2)
    );
    assert_eq!(
        state["gpu_settings"]["restore"][1]["persistence_mode"]["status"],
        "restored"
    );
    assert_eq!(
        state["gpu_settings"]["restore"][1]["power_limit"]["status"],
        "restored"
    );
    assert_eq!(
        smi_writes(&host),
        vec![
            vec!["nvidia-smi", "-i", BUS1, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS1, "-pl", "250"],
            vec!["nvidia-smi", "-i", BUS1, "-lgc", "0,2100"],
            vec!["nvidia-smi", "-i", BUS1, "-lmc", "5000,10501"],
            vec!["nvidia-smi", "-i", BUS2, "-pm", "1"],
            vec!["nvidia-smi", "-i", BUS2, "-pl", "120"],
        ]
    );
}

#[test]
fn post_swap_applies_on_stock_restored_skips_on_failed_and_handles_corrupt_or_first_install() {
    // 1. STOCK_RESTORED applies saved policy.
    let host = runner_scene();
    add_original(&host);
    put_policy(
        &host,
        HOST_DATA_DIR,
        &json!({"gpus": {BUS1: {"persistence_mode": true, "gpu_locked_clocks_mhz": {"min": 0, "max": 1800}}}}),
    );
    host.preset_once(
        "nvidia-smi",
        &SNAPSHOT_QUERY,
        FakeOutput::stdout(&format!("{BUS1}, Disabled, 450, 450\n")),
    );
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Enabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
        ],
    );
    host.preset_once(
        "nvidia-smi",
        &["--query-gpu=driver_version", "--format=csv,noheader"],
        FakeOutput::stdout("wrong\n"),
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "STOCK_RESTORED");
    assert_eq!(
        state["gpu_settings"]["restore"][0]["gpu_locked_clocks"]["status"],
        "restored"
    );

    // 2. FAILED driver check skips policy with driver_not_confirmed and 0 writes.
    let host = runner_scene();
    put_policy(
        &host,
        HOST_DATA_DIR,
        &json!({"gpus": {BUS1: {"persistence_mode": true}}}),
    );
    host.preset_once(
        "nvidia-smi",
        &SNAPSHOT_QUERY,
        FakeOutput::stdout(&format!("{BUS1}, Disabled, 450, 450\n")),
    );
    host.preset(
        "nvidia-smi",
        &["--query-gpu=driver_version", "--format=csv,noheader"],
        FakeOutput::stdout("wrong\n"),
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "FAILED");
    assert_eq!(
        state["gpu_settings"]["skipped_reason"],
        "driver_not_confirmed"
    );
    assert!(smi_writes(&host).is_empty());

    // 3. Corrupt policy records policy_error without failing task or dropping snapshot restore.
    let host = runner_scene();
    host.mkdir(&format!("{HOST_DATA_DIR}/manager"));
    host.put_text(&format!("{HOST_DATA_DIR}/manager/gpu-policy.json"), "{bad");
    host.preset_once(
        "nvidia-smi",
        &SNAPSHOT_QUERY,
        FakeOutput::stdout(&format!("{BUS1}, Enabled, 65, 70\n")),
    );
    host.preset_once(
        "nvidia-smi",
        &SNAPSHOT_QUERY,
        FakeOutput::stdout(&format!("{BUS1}, Disabled, 70, 70\n")),
    );
    host.preset_once(
        "nvidia-smi",
        &SNAPSHOT_QUERY,
        FakeOutput::stdout(&format!("{BUS1}, Enabled, 65, 70\n")),
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(state["gpu_settings"]["policy_error"], "invalid");
    assert_eq!(
        state["gpu_settings"]["restore"][0]["power_limit"]["status"],
        "restored"
    );

    // 4. First install (loaded_version_start == NotLoaded) WITH saved policy applies policy.
    let host = runner_scene();
    host.unload_module("nvidia");
    put_policy(
        &host,
        HOST_DATA_DIR,
        &json!({"gpus": {BUS1: {"persistence_mode": true}}}),
    );
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Enabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
        ],
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "SUCCEEDED");
    assert_eq!(
        state["gpu_settings"]["restore"][0]["persistence_mode"]["status"],
        "restored"
    );
    assert_eq!(
        smi_writes(&host),
        vec![vec!["nvidia-smi", "-i", BUS1, "-pm", "1"]]
    );
}

// ---- AC-7: On-demand HTTP API security, validation, save/apply/reset --------

#[tokio::test]
async fn gpu_policy_api_enforces_auth_csrf_headers_validation_and_roundtrip() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;
    let session = format!("nvm_session={cookie}");
    let origin = "http://nas.example:8199";

    // Auth required on all 4 endpoints.
    for (method, uri) in [
        (Method::GET, "/api/gpu-policy"),
        (Method::PUT, "/api/gpu-policy"),
        (Method::POST, "/api/gpu-policy/apply"),
        (Method::POST, "/api/gpu-policy/reset"),
    ] {
        let (status, headers, body) = raw_request(
            &app,
            method.clone(),
            uri,
            Vec::new(),
            &[
                (header::ORIGIN, origin),
                (header::CONTENT_TYPE, "application/json"),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{method} {uri}: {body}");
        assert_eq!(body["error"], "auth.required");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert!(headers.get(header::CONTENT_SECURITY_POLICY).is_some());
        assert_eq!(
            headers
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );
    }

    // Missing/foreign Origin rejected with 403.
    for uri in [
        "/api/gpu-policy",
        "/api/gpu-policy/apply",
        "/api/gpu-policy/reset",
    ] {
        let method = if uri == "/api/gpu-policy" {
            Method::PUT
        } else {
            Method::POST
        };
        let (status, _, body) = raw_request(
            &app,
            method,
            uri,
            b"{}".to_vec(),
            &[
                (header::COOKIE, &session),
                (header::CONTENT_TYPE, "application/json"),
            ],
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{uri}: {body}");
        assert_eq!(body["error"], "auth.origin_mismatch");
    }

    // Wrong method -> 405 JSON with Allow + CSP.
    let (status, headers, body) = raw_request(
        &app,
        Method::DELETE,
        "/api/gpu-policy",
        Vec::new(),
        &[(header::ORIGIN, origin), (header::COOKIE, &session)],
    )
    .await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{body}");
    assert_eq!(body["error"], "request.invalid");
    assert!(headers.get(header::ALLOW).is_some());

    // Non-JSON -> 415, oversized -> 413, unknown field -> 400, bad bus -> 400.
    let (status, _, body) = raw_request(
        &app,
        Method::PUT,
        "/api/gpu-policy",
        b"{}".to_vec(),
        &[
            (header::ORIGIN, origin),
            (header::COOKIE, &session),
            (header::CONTENT_TYPE, "text/plain"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::UNSUPPORTED_MEDIA_TYPE, "{body}");

    let (status, _, _) = raw_request(
        &app,
        Method::PUT,
        "/api/gpu-policy",
        vec![b' '; JSON_BODY_LIMIT + 10],
        &[
            (header::ORIGIN, origin),
            (header::COOKIE, &session),
            (header::CONTENT_TYPE, "application/json"),
        ],
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);

    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "policy": {"fan_speed": 90}}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": "-q", "policy": {"persistence_mode": true}}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");

    // Out-of-range power on live GPU -> 422 without persisting file.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": "0000:01:00.0",
            "policy": {"power_limit_watts": "500"},
            "apply": true
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "gpu_policy.out_of_range");
    assert!(!app.host.exists("/var/lib/nvm/manager/gpu-policy.json"));

    // Valid PUT with short bus ID canonicalizes, saves, applies, and reads back.
    preset_caps(
        &app.host,
        &[
            cap_row(
                BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "1800", "3105", "5000",
                "10501", "RTX 4090",
            ),
        ],
    );
    let (status, body, headers) = request(
        &app,
        Method::PUT,
        "/api/gpu-policy",
        Some(json!({
            "pci_bus_id": "0000:01:00.0",
            "policy": {
                "persistence_mode": true,
                "power_limit_watts": "250.00",
                "gpu_locked_clocks_mhz": {"min": 0, "max": 2100},
                "memory_locked_clocks_mhz": {"min": 5000, "max": 10501}
            },
            "apply": true
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(body["policy"]["gpus"][BUS1]["power_limit_watts"], "250");
    assert_eq!(body["results"][0]["persistence_mode"]["status"], "applied");
    assert_eq!(body["results"][0]["power_limit"]["status"], "applied");
    assert_eq!(body["results"][0]["gpu_locked_clocks"]["status"], "applied");
    assert_eq!(
        body["results"][0]["memory_locked_clocks"]["status"],
        "applied"
    );

    // GET reflects saved policy + live capabilities.
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"][BUS1]["power_limit_watts"], "250");
    assert_eq!(body["policy_error"], Value::Null);
    assert_eq!(body["live"]["value"][0]["gpu_clocks_supported"], true);
    assert_eq!(body["live"]["value"][0]["memory_clocks_supported"], true);

    // Reset GPU & clear saved policy runs -rgc, -rmc, -pl <default>, -pm 0 in order.
    preset_caps(
        &app.host,
        &[
            cap_row(
                BUS1, "8.9", "Enabled", "250", "450", "150", "450", "1800", "3105", "5000",
                "10501", "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
                "RTX 4090",
            ),
        ],
    );
    let before_writes = smi_writes(&app.host).len();
    let (status, body) = post(
        &app,
        "/api/gpu-policy/reset",
        json!({"pci_bus_id": BUS1, "clear_policy": true}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"], json!({}));
    assert_eq!(body["results"][0]["gpu_locked_clocks"]["status"], "reset");
    assert_eq!(
        body["results"][0]["memory_locked_clocks"]["status"],
        "reset"
    );
    assert_eq!(body["results"][0]["power_limit"]["status"], "reset");
    assert_eq!(body["results"][0]["persistence_mode"]["status"], "reset");
    let reset_cmds = &smi_writes(&app.host)[before_writes..];
    assert_eq!(
        reset_cmds,
        &[
            vec!["nvidia-smi", "-i", BUS1, "-rgc"],
            vec!["nvidia-smi", "-i", BUS1, "-rmc"],
            vec!["nvidia-smi", "-i", BUS1, "-pl", "450"],
            vec!["nvidia-smi", "-i", BUS1, "-pm", "0"],
        ]
    );
}

#[tokio::test]
async fn gpu_policy_api_blocks_active_task_startup_failure_and_recovers_corrupt_file() {
    let _guard = LOG_LOCK.read().await;
    // 1. Corrupt file: GET shows policy_error, PUT & apply return 409, reset all + clear_policy recovers.
    let host = default_host();
    host.mkdir("/var/lib/nvm/manager");
    host.put_text("/var/lib/nvm/manager/gpu-policy.json", "broken");
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"], Value::Null);
    assert_eq!(body["policy_error"]["key"], "gpu_policy.unreadable");
    assert_eq!(body["policy_error"]["params"]["reason"], "invalid");

    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "policy": {"persistence_mode": true}}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "gpu_policy.unreadable");

    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "gpu_policy.unreadable");

    let (status, body) = post(
        &app,
        "/api/gpu-policy/reset",
        json!({"pci_bus_id": null, "clear_policy": true}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"], json!({}));

    // 2. Active task running -> 409 gpu_policy.task_running on apply/reset/PUT(apply:true).
    write_state(&app.host, TASK_ID, Status::Running, Some(Phase::Write));
    app.host
        .set_unit(TASK_ID, "active", "running", "success", 0);
    for (method, uri, payload) in [
        (
            Method::PUT,
            "/api/gpu-policy",
            json!({"pci_bus_id": BUS1, "policy": {"persistence_mode": true}, "apply": true}),
        ),
        (Method::POST, "/api/gpu-policy/apply", json!({})),
        (Method::POST, "/api/gpu-policy/reset", json!({})),
    ] {
        let (status, body, _) = request(&app, method, uri, Some(payload), Some(&cookie)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{uri}: {body}");
        assert_eq!(body["error"], "gpu_policy.task_running");
    }

    // 3. !pid_host_ok -> GET reports startup_check_failed, apply/reset return 409 gpu_policy.startup_blocked.
    let host = default_host();
    let mut startup = healthy_startup(&host);
    startup.pid_host_ok = false;
    startup.host_data_dir = None;
    startup.problems.push(StartupProblem::PidHost);
    let app = common::app(host, settings(), startup);
    let cookie = setup_app(&app, "longpass99").await;
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["pid_host_ok"], false);
    assert_eq!(body["live"]["unknown"]["key"], REASON_STARTUP_CHECK_FAILED);
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "gpu_policy.startup_blocked");
    let (status, body) = post(&app, "/api/gpu-policy/reset", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "gpu_policy.startup_blocked");

    // 4. Unsupported architecture on PUT -> 422 gpu_policy.unsupported_architecture without writing disk.
    let host = default_host();
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "7.5", "Disabled", "200", "200", "100", "250", "300", "2100", "405", "7000",
            "RTX 2080",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": BUS1,
            "policy": {"memory_locked_clocks_mhz": {"min": 5000, "max": 7000}},
            "apply": false
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "gpu_policy.unsupported_architecture");
    assert!(!app.host.exists("/var/lib/nvm/manager/gpu-policy.json"));
    // And exit failure on live query returns unknown with exact exit classification on GET.
    app.host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput {
            exit: Exit::TimedOut,
            stdout: Vec::new(),
            stderr: Vec::new(),
            delay: Duration::ZERO,
        },
    );
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"]["unknown"]["key"], REASON_TIMED_OUT);
}

// ---- Startup timeout, task isolation, strict validation & reset regressions -

struct ReleaseGates(Vec<Arc<common::fake_host::Gate>>);

impl Drop for ReleaseGates {
    fn drop(&mut self) {
        for gate in &self.0 {
            gate.release();
        }
    }
}

async fn wait_gate_blocked(gate: &common::fake_host::Gate, label: &str) {
    let start = Instant::now();
    while !gate.blocked() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out waiting for gate {label}"
        );
        std::thread::sleep(Duration::from_millis(2));
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn startup_timeout_cancels_remaining_policy_commands_before_listening() {
    let _guard = LOG_LOCK.write().await;

    let host = healthy_web_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({
            "gpus": {
                BUS1: {
                    "persistence_mode": true,
                    "power_limit_watts": "250",
                    "gpu_locked_clocks_mhz": {"min": 0, "max": 2100},
                    "memory_locked_clocks_mhz": {"min": 5000, "max": 10501}
                }
            }
        }),
    );
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let pm_gate = host.set_gate("nvidia-smi", &["-i", BUS1, "-pm", "1"]);
    let pl_gate = host.set_gate("nvidia-smi", &["-i", BUS1, "-pl", "250"]);
    let lgc_gate = host.set_gate("nvidia-smi", &["-i", BUS1, "-lgc", "0,2100"]);
    let _release = ReleaseGates(vec![pm_gate.clone(), pl_gate.clone(), lgc_gate.clone()]);

    let mut set = settings();
    set.port = 0;
    let root = std::env::temp_dir().join(format!("nvm-gpu-policy-to-{}", store::random_hex(8)));
    std::fs::create_dir(&root).unwrap();
    let sink = SharedBuf::default();
    log::set_sink(Box::new(sink.clone()));

    let task = tokio::spawn(web::serve_with(set, Arc::new(host.clone()), root.clone()));

    // Gate -pm (25s), -pl (25s), -lgc (11s) -> exceeds 60s startup budget.
    wait_gate_blocked(&pm_gate, "-pm").await;
    host.advance(Duration::from_secs(25));
    tokio::time::advance(Duration::from_secs(25)).await;
    pm_gate.release();

    wait_gate_blocked(&pl_gate, "-pl").await;
    host.advance(Duration::from_secs(25));
    tokio::time::advance(Duration::from_secs(25)).await;
    pl_gate.release();

    wait_gate_blocked(&lgc_gate, "-lgc").await;
    // The -lgc command timeout must be capped to the remaining startup budget (<= 10s).
    let lgc_cmd = host
        .commands()
        .into_iter()
        .find(|c| c.program == "nvidia-smi" && c.args.iter().any(|a| a == "-lgc"))
        .expect("-lgc command recorded");
    assert!(
        lgc_cmd.timeout <= Duration::from_secs(10),
        "expected -lgc timeout <= remaining 10s budget, got {:?}",
        lgc_cmd.timeout
    );

    host.advance(Duration::from_secs(11));
    tokio::time::advance(Duration::from_secs(11)).await;

    // Wait for server to log listening after startup budget expires.
    let listen_wait = Instant::now();
    loop {
        let text = String::from_utf8_lossy(&sink.0.lock().unwrap()).into_owned();
        if text.contains("\"event\":\"listening\"") || task.is_finished() {
            break;
        }
        assert!(
            listen_wait.elapsed() < Duration::from_secs(10),
            "server never logged listening after startup timeout: {text}"
        );
        std::thread::sleep(Duration::from_millis(2));
        tokio::task::yield_now().await;
    }

    // Enter Write on a running task, then release -lgc gate; detached worker must issue zero further commands.
    write_state(&host, TASK_ID, Status::Running, Some(Phase::Write));
    host.set_unit(TASK_ID, "active", "running", "success", 0);
    lgc_gate.release();
    std::thread::sleep(Duration::from_millis(50));

    let raw = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
    task.abort();
    let _ = task.await;
    log::set_sink(Box::new(std::io::sink()));
    let _ = std::fs::remove_dir_all(&root);
    host.assert_red_lines();

    let lines: Vec<Value> = raw
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json log"))
        .collect();
    assert!(
        lines.iter().any(|l| l["event"] == "listening"),
        "expected listening log: {raw}"
    );
    let timeout_logs: Vec<&Value> = lines
        .iter()
        .filter(|l| l["event"] == "gpu_policy_apply_failed")
        .collect();
    assert_eq!(
        timeout_logs.len(),
        1,
        "expected exactly one gpu_policy_apply_failed log: {raw}"
    );
    assert_eq!(timeout_logs[0]["reason"]["key"], REASON_TIMED_OUT);

    let writes = smi_writes(&host);
    assert!(
        !writes.iter().any(|argv| argv.iter().any(|a| a == "-lmc")),
        "detached startup worker issued -lmc after timeout: {writes:?}"
    );
    // Also no post-timeout readback capability query should have been issued after -lgc.
    let cap_queries = host
        .argv_log()
        .into_iter()
        .filter(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && a.get(1).map(String::as_str) == Some(CAP_QUERY[0])
        })
        .count();
    assert_eq!(
        cap_queries, 1,
        "expected only the initial capability query before timeout, got {cap_queries}"
    );
}

#[tokio::test]
async fn active_or_unreadable_task_blocks_all_nvidia_smi_calls_on_get_save_only_and_clear() {
    let _guard = LOG_LOCK.read().await;
    // 1. Active RUNNING unit in Phase::Write.
    let host = default_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({"gpus": {BUS1: {"power_limit_watts": "250"}}}),
    );
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;
    write_state(&app.host, TASK_ID, Status::Running, Some(Phase::Write));
    app.host
        .set_unit(TASK_ID, "active", "running", "success", 0);

    let smi_count = |h: &FakeHost| {
        h.argv_log()
            .into_iter()
            .filter(|a| a.first().map(String::as_str) == Some("nvidia-smi"))
            .count()
    };

    // GET /api/gpu-policy returns 200 with unknown live and ZERO nvidia-smi calls.
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["live"]["unknown"]["key"].is_string(),
        "GET must report live.unknown while task is running: {body}"
    );
    assert_eq!(
        smi_count(&app.host),
        0,
        "GET invoked nvidia-smi during a running task"
    );

    // Save-only PUT returns 200, updates disk, returns unknown live, ZERO nvidia-smi calls.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": BUS1,
            "policy": {"power_limit_watts": "240"},
            "apply": false
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"][BUS1]["power_limit_watts"], "240");
    assert!(
        body["live"]["unknown"]["key"].is_string(),
        "Save-only PUT must report live.unknown while task is running: {body}"
    );
    assert_eq!(
        smi_count(&app.host),
        0,
        "Save-only PUT invoked nvidia-smi during a running task"
    );

    // Clear PUT (policy: null, apply: false) returns 200, removes entry, unknown live, ZERO nvidia-smi calls.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": BUS1,
            "policy": null,
            "apply": false
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"], json!({}));
    assert!(
        body["live"]["unknown"]["key"].is_string(),
        "Clear PUT must report live.unknown while task is running: {body}"
    );
    assert_eq!(
        smi_count(&app.host),
        0,
        "Clear PUT invoked nvidia-smi during a running task"
    );

    // PUT(apply: true) and POST /apply still return 409 gpu_policy.task_running with ZERO nvidia-smi calls.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": BUS1,
            "policy": {"persistence_mode": true},
            "apply": true
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "gpu_policy.task_running");
    let (status, body) = post(&app, "/api/gpu-policy/apply", json!({}), Some(&cookie)).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "gpu_policy.task_running");
    assert_eq!(smi_count(&app.host), 0);

    // 2. Unreadable task unit query (systemctl exits 1) also blocks all live nvidia-smi calls.
    let host = default_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({"gpus": {BUS1: {"power_limit_watts": "250"}}}),
    );
    let (app, cookie) = signed_in_app(host).await;
    app.host.preset(
        "systemctl",
        &[],
        FakeOutput::code(1).with_stderr("Failed to connect to bus"),
    );
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"]["unknown"]["key"], REASON_EXIT_STATUS);
    assert_eq!(smi_count(&app.host), 0);

    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": BUS1,
            "policy": {"power_limit_watts": "240"},
            "apply": false
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"]["unknown"]["key"], REASON_EXIT_STATUS);
    assert_eq!(smi_count(&app.host), 0);
}

#[tokio::test]
async fn put_omitting_policy_returns_400_and_leaves_disk_unchanged_while_null_and_empty_remove() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({"gpus": {BUS1: {"power_limit_watts": "250"}}}),
    );
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;
    let policy_path = "/var/lib/nvm/manager/gpu-policy.json";
    let before_bytes = app.host.file(policy_path).expect("saved policy file");

    // Omitting "policy" must fail with 400 request.invalid and leave exact disk bytes unchanged.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "apply": false}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["error"], "request.invalid");
    assert_eq!(
        app.host.file(policy_path).unwrap(),
        before_bytes,
        "omitted policy must not modify disk bytes"
    );

    // Explicit "policy": {} still removes the entry.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "policy": {}, "apply": false}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"], json!({}));

    // Re-save, then explicit "policy": null still removes the entry.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "policy": {"power_limit_watts": "250"}, "apply": false}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"][BUS1]["power_limit_watts"], "250");

    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "policy": null, "apply": false}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"], json!({}));
}

#[tokio::test]
async fn reset_all_with_failed_inventory_query_logs_apply_failed_and_reports_clear_separately() {
    let _guard = LOG_LOCK.write().await;

    let host = default_host();
    put_policy(
        &host,
        CONTAINER_DATA_DIR,
        &json!({"gpus": {BUS1: {"power_limit_watts": "250"}}}),
    );
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::code(1).with_stderr("NVIDIA-SMI has failed"),
    );
    let (app, cookie) = signed_in_app(host).await;

    // 1. Reset all without clearing file -> logs gpu_policy_apply_failed (never gpu_policy_reset), reports reset_error.
    let sink = SharedBuf::default();
    log::set_sink(Box::new(sink.clone()));
    let (status, body) = post(&app, "/api/gpu-policy/reset", json!({}), Some(&cookie)).await;
    let raw = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
    log::set_sink(Box::new(std::io::sink()));

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["reset_error"]["key"], REASON_EXIT_STATUS, "{body}");
    assert_eq!(body["reset_error"]["params"]["code"], 1, "{body}");
    assert_eq!(body["policy_cleared"], false, "{body}");
    assert_eq!(body["live"]["unknown"]["key"], REASON_EXIT_STATUS, "{body}");
    let lines: Vec<Value> = raw
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json log"))
        .collect();
    assert!(
        lines
            .iter()
            .any(|l| l["event"] == "gpu_policy_apply_failed"),
        "expected gpu_policy_apply_failed log: {raw}"
    );
    assert!(
        !lines.iter().any(|l| l["event"] == "gpu_policy_reset"),
        "must not log gpu_policy_reset when inventory query failed: {raw}"
    );

    // 2. Reset all with clear_policy: true -> clears file separately AND still logs gpu_policy_apply_failed + reset_error.
    let sink2 = SharedBuf::default();
    log::set_sink(Box::new(sink2.clone()));
    let (status, body) = post(
        &app,
        "/api/gpu-policy/reset",
        json!({"pci_bus_id": null, "clear_policy": true}),
        Some(&cookie),
    )
    .await;
    let raw2 = String::from_utf8(sink2.0.lock().unwrap().clone()).unwrap();
    log::set_sink(Box::new(std::io::sink()));

    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["policy"]["gpus"], json!({}), "{body}");
    assert_eq!(body["policy_cleared"], true, "{body}");
    assert_eq!(body["reset_error"]["key"], REASON_EXIT_STATUS, "{body}");
    let lines2: Vec<Value> = raw2
        .lines()
        .map(|l| serde_json::from_str(l).expect("valid json log"))
        .collect();
    assert!(
        lines2
            .iter()
            .any(|l| l["event"] == "gpu_policy_apply_failed"),
        "expected gpu_policy_apply_failed log: {raw2}"
    );
    assert!(
        !lines2.iter().any(|l| l["event"] == "gpu_policy_reset"),
        "must not log gpu_policy_reset on failed inventory query: {raw2}"
    );
}

#[tokio::test]
async fn reset_skips_out_of_range_default_power_limit_while_resetting_other_controls() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    preset_caps(
        &host,
        &[
            cap_row(
                BUS1, "8.9", "Enabled", "220", "250", "150", "249.999", "1800", "3105", "5000",
                "10501", "RTX 4090",
            ),
            cap_row(
                BUS1, "8.9", "Disabled", "220", "250", "150", "249.999", "210", "3105", "405",
                "10501", "RTX 4090",
            ),
        ],
    );
    let (app, cookie) = signed_in_app(host).await;
    let (status, body) = post(
        &app,
        "/api/gpu-policy/reset",
        json!({"pci_bus_id": BUS1, "clear_policy": false}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["results"][0]["power_limit"],
        json!({"status": "could_not_apply", "reason": "value_out_of_range"}),
        "{body}"
    );
    assert_eq!(body["results"][0]["gpu_locked_clocks"]["status"], "reset");
    assert_eq!(
        body["results"][0]["memory_locked_clocks"]["status"],
        "reset"
    );
    assert_eq!(body["results"][0]["persistence_mode"]["status"], "reset");
    assert_eq!(
        smi_writes(&app.host),
        vec![
            vec!["nvidia-smi", "-i", BUS1, "-rgc"],
            vec!["nvidia-smi", "-i", BUS1, "-rmc"],
            vec!["nvidia-smi", "-i", BUS1, "-pm", "0"],
        ]
    );
}

#[test]
fn first_install_failed_driver_check_records_skip_with_policy_and_null_without() {
    // 1. First-install (NotLoaded) WITH saved policy + wrong driver version -> driver_not_confirmed, 0 writes.
    let host = runner_scene();
    host.unload_module("nvidia");
    put_policy(
        &host,
        HOST_DATA_DIR,
        &json!({"gpus": {BUS1: {"persistence_mode": true}}}),
    );
    host.preset(
        "nvidia-smi",
        &["--query-gpu=driver_version", "--format=csv,noheader"],
        FakeOutput::stdout("wrong\n"),
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "FAILED");
    assert_eq!(
        state["gpu_settings"]["skipped_reason"], "driver_not_confirmed",
        "{state}"
    );
    assert!(smi_writes(&host).is_empty());

    // 2. First-install (NotLoaded) WITH unreadable policy file + wrong driver version -> driver_not_confirmed, 0 writes.
    let host = runner_scene();
    host.unload_module("nvidia");
    host.mkdir(&format!("{HOST_DATA_DIR}/manager"));
    host.put_text(&format!("{HOST_DATA_DIR}/manager/gpu-policy.json"), "{bad");
    host.preset(
        "nvidia-smi",
        &["--query-gpu=driver_version", "--format=csv,noheader"],
        FakeOutput::stdout("wrong\n"),
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "FAILED");
    assert_eq!(
        state["gpu_settings"]["skipped_reason"], "driver_not_confirmed",
        "{state}"
    );
    assert!(smi_writes(&host).is_empty());

    // 3. First-install (NotLoaded) WITHOUT policy + wrong driver version -> gpu_settings remains null.
    let host = runner_scene();
    host.unload_module("nvidia");
    host.preset(
        "nvidia-smi",
        &["--query-gpu=driver_version", "--format=csv,noheader"],
        FakeOutput::stdout("wrong\n"),
    );
    let state = run_task(&host);
    assert_eq!(state["status"], "FAILED");
    assert_eq!(state["gpu_settings"], Value::Null, "{state}");
    assert!(smi_writes(&host).is_empty());
}

#[tokio::test]
async fn malformed_pci_separators_are_rejected_with_400_on_put_apply_and_reset() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Disabled", "450", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;

    for bad_bus in ["0000:01:00:0", "0000.01:00.0", "0000:01.00.0"] {
        let (status, body) = put(
            &app,
            "/api/gpu-policy",
            json!({
                "pci_bus_id": bad_bus,
                "policy": {"persistence_mode": true},
                "apply": true
            }),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "PUT {bad_bus}: {body}");
        assert_eq!(body["error"], "request.invalid");

        let (status, body) = post(
            &app,
            "/api/gpu-policy/apply",
            json!({"pci_bus_id": bad_bus}),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "APPLY {bad_bus}: {body}");
        assert_eq!(body["error"], "request.invalid");

        let (status, body) = post(
            &app,
            "/api/gpu-policy/reset",
            json!({"pci_bus_id": bad_bus, "clear_policy": true}),
            Some(&cookie),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "RESET {bad_bus}: {body}");
        assert_eq!(body["error"], "request.invalid");
    }

    assert!(!app.host.exists("/var/lib/nvm/manager/gpu-policy.json"));
    assert!(
        !app.host
            .argv_log()
            .iter()
            .any(|a| a.first().map(String::as_str) == Some("nvidia-smi")),
        "malformed PCI bus must fail before any nvidia-smi invocation"
    );
}

// ---- Lock-held 470 fallback isolation & read-only GET -----------------------

const WRITE_PHASE_ID: &str = "20261005T101530Z-abcdef12";
const WRITE_PHASE_DATASET: &str = "tank/ROOT/env/usr";

fn setup_killed_in_write_phase(host: &FakeHost) {
    let paths = Paths::new(CONTAINER_DATA_DIR);
    let mut state = write_state(host, WRITE_PHASE_ID, Status::Running, Some(Phase::Write));
    state.rootfs = Some(Rootfs {
        dataset: WRITE_PHASE_DATASET.into(),
        readonly_before: "on".into(),
    });
    state.replace.push(ReplaceRecord {
        pass: Pass::Update,
        module_version_before: None,
        file_changed: None,
        module_correction: None,
        unloaded: vec!["nvidia_uvm".into()],
        unload_waits: Vec::new(),
        occupancy_waits: Vec::new(),
        reloaded: Vec::new(),
        refresh_exit: None,
        ldconfig_exit: None,
        readback_ok: None,
        readonly_after: None,
    });
    task_state::write(host, &paths, &state).unwrap();
    host.mkdir(paths.task_dir(WRITE_PHASE_ID).to_str().unwrap());
    host.add_mount(WRITE_PHASE_DATASET, RW_MOUNT, "zfs", "rw");
    host.put_text(RW_TMP_PATH, "half-written");
    let _ = host.run(&Cmd::new(At::Host, "zfs", HOST_CMD_TIMEOUT).args([
        "set",
        "readonly=off",
        WRITE_PHASE_DATASET,
    ]));
    assert_eq!(host.readonly(), "off");
    host.clear_presets_and_commands();
}

#[tokio::test]
async fn get_holds_locks_across_470_fallback_preventing_overlap_with_submitted_local_task() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    prime_canonical(&host, "580.173.02");
    fake_host::prime_kernel_headers(&host, KERNEL);
    host.remove_mount("/usr");
    host.add_mount("tank/ROOT/default/usr", "/usr", "zfs", "ro");
    host.unload_module("nvidia_drm");
    host.unload_module("nvidia_modeset");
    host.unload_module("nvidia_uvm");
    host.load_module("nvidia", 0, &[]);
    let (app, cookie) = signed_in_app(host).await;

    // Prepare a valid local driver row and obtain a ready plan_id before racing GET and submit.
    let row_id = "20260928T101530Z-3f9a0c12-build";
    let row_raw = format!("/var/lib/nvm/drivers/{row_id}/nvidia.raw");
    let host_row_raw = format!("{HOST_DATA_DIR}/drivers/{row_id}/nvidia.raw");
    let row_bytes = b"local row bytes";
    app.host.put_file(&row_raw, row_bytes.to_vec());
    let listing = canonical_listing(KERNEL, "580.178.04");
    app.host.set_listing(&row_raw, &listing);
    app.host.set_listing(&host_row_raw, &listing);
    let record = json!({
        "kind": "official",
        "version": "580.178.04",
        "sha256": sha256_hex(row_bytes),
        "size": row_bytes.len(),
        "target_kernel": KERNEL,
        "created_at": 7,
        "fingerprint": null,
        "original_of": null,
        "keep": null
    });
    app.host.put_text(
        &format!("/var/lib/nvm/drivers/{row_id}/record.json"),
        &record.to_string(),
    );
    let (status, plan) = post_plan(&app, &cookie, json!({"kind": "local", "row_id": row_id})).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["result"], "ready", "{plan}");
    let plan_id = plan["plan_id"].as_str().unwrap().to_string();

    // Gate 12-column compute_cap query (returns 470 unsupported field), 11-column fallback, and rmmod.
    let gate_cap = app.host.set_gate_output(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::code(2).with_stderr("Field \"compute_cap\" is not a valid field to query.\n"),
    );
    let gate_legacy = app.host.set_gate_output(
        "nvidia-smi",
        &LEGACY_CAP_QUERY,
        FakeOutput::stdout(&format!(
            "{BUS1}, Enabled, 120, 150, 80, 180, 300, 1200, 405, 3000, Quadro K6000\n"
        )),
    );
    let gate_rmmod = app.host.set_gate("rmmod", &["nvidia"]);
    let _release = ReleaseGates(vec![
        gate_cap.clone(),
        gate_legacy.clone(),
        gate_rmmod.clone(),
    ]);

    // 1. Start GET /api/gpu-policy and wait until it blocks in the 12-column compute_cap query.
    let app_get = app.clone();
    let cookie_get = cookie.clone();
    let get_handle =
        tokio::spawn(async move { get(&app_get, "/api/gpu-policy", Some(&cookie_get)).await });
    wait_gate_blocked(&gate_cap, "compute_cap query").await;

    // 2. Submit the prepared local plan while GET is in flight.
    let app_submit = app.clone();
    let cookie_submit = cookie.clone();
    let submit_handle =
        tokio::spawn(async move { post_task(&app_submit, &cookie_submit, &plan_id, "skip").await });

    // Give submit a chance to race into rmmod if locks are NOT held across GET.
    let race_wait = Instant::now();
    while race_wait.elapsed() < Duration::from_millis(350) && !gate_rmmod.blocked() {
        std::thread::sleep(Duration::from_millis(5));
        tokio::task::yield_now().await;
    }

    // 3. Release the unsupported-field response so GET proceeds to the 11-column 470 fallback.
    gate_cap.release();
    wait_gate_blocked(&gate_legacy, "470 legacy fallback query").await;

    // At the exact moment the 11-column fallback is executing, the task MUST NOT have started or entered rmmod.
    assert_eq!(
        app.host.count("systemd-run"),
        0,
        "task started before GET 470 fallback completed"
    );
    assert!(
        !gate_rmmod.blocked(),
        "GET 11-column 470 fallback overlapped with runner rmmod"
    );
    assert!(
        !submit_handle.is_finished(),
        "POST /api/tasks must block on control_lock until GET finishes its 470 fallback"
    );

    // 4. Release the 11-column fallback; GET finishes cleanly and releases both locks, unblocking submit.
    gate_legacy.release();
    let (get_status, get_body) = get_handle.await.unwrap();
    assert_eq!(get_status, StatusCode::OK, "{get_body}");
    assert_eq!(get_body["live"]["value"][0]["pci_bus_id"], BUS1);

    let (submit_status, submit_body) = submit_handle.await.unwrap();
    assert_eq!(submit_status, StatusCode::ACCEPTED, "{submit_body}");

    // 5. Runner now reaches rmmod; verify a fresh GET during rmmod issues ZERO nvidia-smi calls.
    wait_gate_blocked(&gate_rmmod, "runner rmmod").await;
    let cap_queries_before = app
        .host
        .argv_log()
        .into_iter()
        .filter(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && matches!(
                    a.get(1).map(String::as_str),
                    Some(q) if q == CAP_QUERY[0] || q == LEGACY_CAP_QUERY[0]
                )
        })
        .count();
    let (during_status, during_body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(during_status, StatusCode::OK, "{during_body}");
    assert_eq!(during_body["live"]["unknown"]["key"], REASON_TASK_RUNNING);

    gate_rmmod.release();
    app.host.wait_for_units(Duration::from_secs(10));

    // Verify strict non-overlapping command ordering: both 12-col and 11-col queries happened BEFORE systemd-run and rmmod.
    let log = app.host.argv_log();
    let cap_pos = log
        .iter()
        .position(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && a.get(1).map(String::as_str) == Some(CAP_QUERY[0])
        })
        .expect("12-col compute_cap query recorded");
    let legacy_pos = log
        .iter()
        .position(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && a.get(1).map(String::as_str) == Some(LEGACY_CAP_QUERY[0])
        })
        .expect("11-col legacy fallback query recorded");
    let start_pos = log
        .iter()
        .position(|a| a.first().map(String::as_str) == Some("systemd-run"))
        .expect("systemd-run recorded");
    let rmmod_pos = log
        .iter()
        .position(|a| a.first().map(String::as_str) == Some("rmmod"))
        .expect("rmmod recorded");
    assert!(
        cap_pos < legacy_pos && legacy_pos < start_pos && start_pos < rmmod_pos,
        "expected cap ({cap_pos}) < legacy ({legacy_pos}) < systemd-run ({start_pos}) < rmmod ({rmmod_pos})"
    );
    let cap_queries_after = log
        .iter()
        .filter(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && matches!(
                    a.get(1).map(String::as_str),
                    Some(q) if q == CAP_QUERY[0] || q == LEGACY_CAP_QUERY[0]
                )
        })
        .count();
    assert_eq!(
        cap_queries_after, cap_queries_before,
        "no additional capability queries may run while task is active"
    );
}

#[tokio::test(start_paused = true)]
async fn get_timeout_cancels_470_fallback_and_releases_locks_promptly() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    let (app, cookie) = signed_in_app(host).await;

    let gate_cap = app.host.set_gate_output(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::code(2).with_stderr("Field \"compute_cap\" is not a valid field to query.\n"),
    );
    app.host.preset(
        "nvidia-smi",
        &LEGACY_CAP_QUERY,
        FakeOutput::stdout(&format!(
            "{BUS1}, Enabled, 120, 150, 80, 180, 300, 1200, 405, 3000, Quadro K6000\n"
        )),
    );
    let _release = ReleaseGates(vec![gate_cap.clone()]);

    let app_get = app.clone();
    let cookie_get = cookie.clone();
    let get_handle =
        tokio::spawn(async move { get(&app_get, "/api/gpu-policy", Some(&cookie_get)).await });
    wait_gate_blocked(&gate_cap, "compute_cap timeout gate").await;

    // Advance tokio time past READING_TIMEOUT so GET returns timed_out and CancelOnDrop fires.
    tokio::time::advance(READING_TIMEOUT + Duration::from_secs(1)).await;
    let (status, body) = get_handle.await.unwrap();
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["live"]["unknown"]["key"], REASON_TIMED_OUT, "{body}");

    // Release the hung compute_cap query: cancelled worker must skip 470 fallback and release both locks.
    gate_cap.release();
    // Wait briefly so an uncancelled worker would have launched the 11-column fallback.
    std::thread::sleep(Duration::from_millis(80));
    let wait_free = Instant::now();
    loop {
        let ctrl =
            truenas_nvidia_driver_manager::admission::control_lock(&app.host, Duration::ZERO);
        if let Ok(mut c) = ctrl {
            let exec = truenas_nvidia_driver_manager::admission::try_execution_lock(&app.host)
                .expect("try_execution_lock must succeed");
            assert!(
                exec.is_some(),
                "execution_lock must be released before control_lock"
            );
            drop(exec);
            let _ = c.release();
            break;
        }
        assert!(
            wait_free.elapsed() < Duration::from_secs(5),
            "control_lock was not released promptly after GET timeout"
        );
        std::thread::sleep(Duration::from_millis(5));
    }

    let legacy_calls = app
        .host
        .argv_log()
        .into_iter()
        .filter(|a| {
            a.first().map(String::as_str) == Some("nvidia-smi")
                && a.get(1).map(String::as_str) == Some(LEGACY_CAP_QUERY[0])
        })
        .count();
    assert_eq!(
        legacy_calls, 0,
        "timed-out GET must cancel 470 fallback before running 11-column query"
    );
}

#[tokio::test]
async fn get_and_policy_routes_on_killed_in_write_phase_leave_host_and_state_untouched() {
    let _guard = LOG_LOCK.read().await;
    let host = default_host();
    let (app, cookie) = signed_in_app(host).await;
    setup_killed_in_write_phase(&app.host);

    let state_path = Paths::new(CONTAINER_DATA_DIR)
        .state(WRITE_PHASE_ID)
        .to_string_lossy()
        .into_owned();
    let task_dir = Paths::new(CONTAINER_DATA_DIR)
        .task_dir(WRITE_PHASE_ID)
        .to_string_lossy()
        .into_owned();
    let before_state = app.host.file(&state_path).expect("state file exists");
    let before_mounts = app.host.mount_table().expect("mount table readable");
    let before_tmp = app.host.file(RW_TMP_PATH).expect("temp file exists");
    assert_eq!(app.host.readonly(), "off");

    let assert_host_untouched = |label: &str| {
        assert_eq!(
            app.host.file(&state_path).as_deref(),
            Some(before_state.as_slice()),
            "{label}: state file was mutated"
        );
        let state_json: Value = serde_json::from_slice(&before_state).unwrap();
        assert_eq!(state_json["status"], "RUNNING", "{label}");
        assert_eq!(
            app.host.mount_table().expect("mount table"),
            before_mounts,
            "{label}: mount table changed"
        );
        assert_eq!(
            app.host.file(RW_TMP_PATH).as_deref(),
            Some(before_tmp.as_slice()),
            "{label}: temporary file was modified or removed"
        );
        assert!(
            app.host.exists(&task_dir),
            "{label}: task directory was removed"
        );
        assert_eq!(
            app.host.readonly(),
            "off",
            "{label}: ZFS readonly property changed"
        );
        assert!(
            !app.host.argv_log().iter().any(|a| {
                matches!(
                    a.first().map(String::as_str),
                    Some("umount") | Some("nvidia-smi")
                ) || (a.first().map(String::as_str) == Some("zfs")
                    && a.get(1).map(String::as_str) == Some("set"))
            }),
            "{label}: unexpected host mutation or nvidia-smi command: {:?}",
            app.host.argv_log()
        );
    };

    // 1. GET /api/gpu-policy must be strictly read-only.
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_host_untouched("GET /api/gpu-policy");
    assert_eq!(
        body["live"]["unknown"]["key"], REASON_TASK_RUNNING,
        "{body}"
    );

    // 2. Save-only PUT succeeds with 200 and live.unknown without mutating crashed task state.
    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({
            "pci_bus_id": BUS1,
            "policy": {"power_limit_watts": "250"},
            "apply": false
        }),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["live"]["unknown"]["key"], REASON_TASK_RUNNING,
        "{body}"
    );
    assert_host_untouched("save-only PUT /api/gpu-policy");

    // 3. Mutating live routes return 409 gpu_policy.task_running without mutating crashed task state.
    for (method, uri, payload) in [
        (
            Method::PUT,
            "/api/gpu-policy",
            json!({"pci_bus_id": BUS1, "policy": {"persistence_mode": true}, "apply": true}),
        ),
        (Method::POST, "/api/gpu-policy/apply", json!({})),
        (Method::POST, "/api/gpu-policy/reset", json!({})),
    ] {
        let (status, body, _) = request(&app, method, uri, Some(payload), Some(&cookie)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{uri}: {body}");
        assert_eq!(body["error"], "gpu_policy.task_running", "{uri}: {body}");
        assert_host_untouched(uri);
    }
}

#[tokio::test]
async fn execution_lock_busy_and_unreadable_or_missing_task_state_block_live_gpu_access_readonly() {
    let _guard = LOG_LOCK.read().await;
    // 1. Held execution_lock (e.g. runner active) blocks GET with admission.lock_busy and mutating routes with 409.
    let host = default_host();
    host.preset(
        "nvidia-smi",
        &CAP_QUERY,
        FakeOutput::stdout(&cap_row(
            BUS1, "8.9", "Enabled", "250", "450", "150", "450", "210", "3105", "405", "10501",
            "RTX 4090",
        )),
    );
    let (app, cookie) = signed_in_app(host).await;
    let exec_guard = truenas_nvidia_driver_manager::admission::try_execution_lock(&app.host)
        .expect("try_execution_lock")
        .expect("execution lock acquired");

    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["live"]["unknown"]["key"], ADMISSION_LOCK_BUSY,
        "{body}"
    );

    let (status, body) = put(
        &app,
        "/api/gpu-policy",
        json!({"pci_bus_id": BUS1, "policy": {"power_limit_watts": "240"}, "apply": false}),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["live"]["unknown"]["key"], ADMISSION_LOCK_BUSY,
        "{body}"
    );

    for (method, uri, payload) in [
        (
            Method::PUT,
            "/api/gpu-policy",
            json!({"pci_bus_id": BUS1, "policy": {"persistence_mode": true}, "apply": true}),
        ),
        (Method::POST, "/api/gpu-policy/apply", json!({})),
        (Method::POST, "/api/gpu-policy/reset", json!({})),
    ] {
        let (status, body, _) = request(&app, method, uri, Some(payload), Some(&cookie)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{uri}: {body}");
        assert_eq!(body["error"], "gpu_policy.task_running", "{uri}: {body}");
    }
    assert!(
        !app.host
            .argv_log()
            .iter()
            .any(|a| a.first().map(String::as_str) == Some("nvidia-smi")),
        "no nvidia-smi call may run while execution_lock is held"
    );
    drop(exec_guard);

    // 2. Corrupt task state file is not rewritten or renamed by GET /api/gpu-policy and blocks nvidia-smi.
    let host = default_host();
    let (app, cookie) = signed_in_app(host).await;
    let corrupt_path = format!("/var/lib/nvm/manager/state/{TASK_ID}.json");
    let corrupt_sidecar = format!("/var/lib/nvm/manager/state/{TASK_ID}.json.unreadable");
    app.host.put_text(&corrupt_path, "{truncated");
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["live"]["unknown"]["key"].is_string(),
        "corrupt task state must block live query: {body}"
    );
    assert_eq!(
        app.host.file_text(&corrupt_path).as_deref(),
        Some("{truncated")
    );
    assert!(
        !app.host.exists(&corrupt_sidecar),
        "GET must not rename corrupt task state aside"
    );

    // 3. Task directory without a state file (missing state) is not rebuilt or deleted by GET /api/gpu-policy.
    let host = default_host();
    let (app, cookie) = signed_in_app(host).await;
    let orphan_dir = format!("/var/lib/nvm/manager/tasks/{TASK_ID}");
    let orphan_state = format!("/var/lib/nvm/manager/state/{TASK_ID}.json");
    app.host.mkdir(&orphan_dir);
    let (status, body) = get(&app, "/api/gpu-policy", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(
        body["live"]["unknown"]["key"].is_string(),
        "missing task state must block live query: {body}"
    );
    assert!(
        app.host.exists(&orphan_dir),
        "GET must not delete orphan task dir"
    );
    assert!(
        !app.host.exists(&orphan_state),
        "GET must not synthesize a missing state stub"
    );
}
