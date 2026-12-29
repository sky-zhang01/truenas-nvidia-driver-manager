//! Runner end-to-end tests for whitelisted `NVreg_*` module parameters:
//! `/in/nvm-nvreg.conf` staging, `NVM_NVREG_CONF=1`, pre-delivery `check_artifact`,
//! coexistence with `check_gpu_unlock`, `record.json` persistence, post-switch
//! `/proc/driver/nvidia/params` verification, and auto-rollback on mismatch.

mod common;

use std::sync::Arc;

use common::*;
use truenas_nvidia_driver_manager::codes::*;
use truenas_nvidia_driver_manager::drivers::{self, Record};
use truenas_nvidia_driver_manager::gpu_unlock::artifact::check_gpu_unlock;
use truenas_nvidia_driver_manager::host::Host;
use truenas_nvidia_driver_manager::nvreg::{self, NvregParams};
use truenas_nvidia_driver_manager::runner::{self, build};
use truenas_nvidia_driver_manager::store::{Paths, Validate};
use truenas_nvidia_driver_manager::task_state::{
    self, new_state, OriginalChoice, Pass, Phase, PlanSource, RowKind, Status, TaskState,
};

const ID: &str = "20260928T101530Z-3f9a0c12";
const OLD_VERSION: &str = "580.173.02";
const NEW_VERSION: &str = "580.178.04";
const OLD_BYTES: &[u8] = b"old driver image";
const NEW_BYTES: &[u8] = b"new driver image";

fn host_paths() -> Paths {
    Paths::new(HOST_DATA_DIR)
}

fn sample_nvreg() -> NvregParams {
    NvregParams {
        enable_resizable_bar: Some(1),
        dynamic_power_management: Some(2),
        enable_stream_mem_ops: None,
        enable_gpu_firmware: None,
    }
}

/// Realistic 580.178.04 open-module `/proc/driver/nvidia/params` fixture.
/// Real 580.178.04 modules register `NVreg_*` with sysfs permission `0`, so
/// `/sys/module/nvidia/parameters/NVreg_*` files do not exist at all.
fn realistic_580_proc_params(rebar: Option<&str>, dpm: Option<&str>, extra: &str) -> String {
    let mut out = String::from(
        "ResmanDebugLevel: 4294967295\n\
         RmLogonRC: 1\n\
         ModifyDeviceFiles: 1\n\
         DeviceFileUID: 0\n\
         DeviceFileGID: 0\n\
         DeviceFileMode: 438\n\
         UsePageAttributeTable: 4294967295\n\
         EnableStreamMemOPs: 0\n\
         RegistryDwords: \"PerfLevelSrc=0x2222; PowerMizerEnable=0x1\"\n\
         RegistryDwordsPerDevice: \"\"\n\
         RmMsg: \"note: colon: inside quoted string\"\n\
         TemporaryFilePath: \"\"\n\
         EnableGpuFirmware: 1\n",
    );
    if let Some(v) = dpm {
        out.push_str(&format!("DynamicPowerManagement: {v}\n"));
    }
    if let Some(v) = rebar {
        out.push_str(&format!("EnableResizableBar: {v}\n"));
    }
    out.push_str(extra);
    out
}

fn official_scene(nvreg: NvregParams, save_original: bool) -> FakeHost {
    let host = FakeHost::new();
    host.mkdir("/boot");
    host.put_text(
        &format!("/boot/config-{KERNEL}"),
        "CONFIG_CC_VERSION_TEXT=\"gcc (Debian 12.2.0-14+deb12u1) 12.2.0\"\n",
    );
    host.remove_mount("/usr");
    host.add_mount("tank/ROOT/default/usr", "/usr", "zfs", "ro");
    host.prepare_build_env();
    host.put_file(CANONICAL_PATH, OLD_BYTES.to_vec());
    host.set_listing(CANONICAL_PATH, &canonical_listing(KERNEL, OLD_VERSION));
    host.put_link("/run/extensions/nvidia.raw", CANONICAL_PATH);
    host.set_driver_version(OLD_VERSION);
    host.load_module("nvidia", 0, &[]);
    official_downloads(&host, NEW_VERSION);

    if save_original {
        let orig_id = format!("{ID}-original");
        let orig_dir = host_paths().row_dir(&orig_id);
        let orig_record = Record {
            kind: RowKind::Original,
            version: OLD_VERSION.into(),
            sha256: sha256_hex(OLD_BYTES),
            size: OLD_BYTES.len() as u64,
            target_kernel: KERNEL.into(),
            created_at: 1,
            fingerprint: None,
            original_of: Some(drivers::OriginalOf {
                kernel: KERNEL.into(),
                truenas_version: TRUENAS_VERSION.into(),
            }),
            keep: Some(false),
            gpu_unlock_targets: Vec::new(),
            nvreg: NvregParams::default(),
        };
        host.put_file(
            orig_dir.join("nvidia.raw").to_str().unwrap(),
            OLD_BYTES.to_vec(),
        );
        host.put_text(
            orig_dir.join("record.json").to_str().unwrap(),
            &serde_json::to_string(&orig_record).unwrap(),
        );
        host.set_listing(
            orig_dir.join("nvidia.raw").to_str().unwrap(),
            &canonical_listing(KERNEL, OLD_VERSION),
        );
    }

    let mut plan = sample_plan(PlanSource::Official);
    plan.version = NEW_VERSION.into();
    plan.original = if save_original {
        OriginalChoice::AlreadySaved
    } else {
        OriginalChoice::Skip
    };
    plan.nvreg = nvreg;
    let state = new_state(ID, 1, plan, Phase::ReadLoadedVersion);
    task_state::write(&host, &host_paths(), &state).unwrap();
    host
}

fn put_build_output_with_nvreg(host: &FakeHost, artifact: &[u8], conf_bytes: Option<&[u8]>) {
    put_build_output(host, ID, NEW_VERSION, artifact);
    let out = format!("{HOST_DATA_DIR}/manager/tasks/{ID}/out/nvidia.raw");
    let ko = format!("usr/lib/modules/{KERNEL}/kernel/drivers/video/nvidia.ko");
    let mut listing = format!(
        "drwxr-xr-x root/root 0 2026-09-28 10:15 squashfs-root/usr\n\
         drwxr-xr-x root/root 0 2026-09-28 10:15 squashfs-root/usr/lib/modules/{KERNEL}\n\
         -rw-r--r-- root/root 10 2026-09-28 10:15 squashfs-root/{ko}\n\
         -rw-r--r-- root/root 10 2026-09-28 10:15 squashfs-root/usr/lib/x86_64-linux-gnu/libnvidia-ml.so.{NEW_VERSION}\n\
         -rwxr-xr-x root/root 10 2026-09-28 10:15 squashfs-root/usr/bin/nvidia-ctk\n\
         -rwxr-xr-x root/root 10 2026-09-28 10:15 squashfs-root/usr/bin/nvidia-container-runtime\n\
         -rwxr-xr-x root/root 10 2026-09-28 10:15 squashfs-root/usr/bin/nvidia-container-runtime-hook\n"
    );
    if let Some(bytes) = conf_bytes {
        listing.push_str(&format!(
            "-rw-r--r-- root/root {} 2026-09-28 10:15 squashfs-root/{}\n",
            bytes.len(),
            nvreg::CONF_MEMBER
        ));
        host.set_extracted(
            &format!(
                "{HOST_DATA_DIR}/manager/tasks/{ID}/inspect-nvreg/{}",
                nvreg::CONF_MEMBER
            ),
            bytes,
        );
    }
    host.set_listing(&out, &listing);
}

fn run(host: &FakeHost) -> std::process::ExitCode {
    let _runner = host.enter_runner_scope();
    let arc: Arc<dyn Host> = Arc::new(host.clone());
    runner::run_with_env(arc, host_paths(), ID, host.build_env().unwrap())
}

fn persisted(host: &FakeHost) -> TaskState {
    match task_state::read(host, &host_paths(), ID) {
        truenas_nvidia_driver_manager::store::JsonRead::Ok(state) => state,
        other => panic!("state unreadable: {other:?}"),
    }
}

fn log_lines(host: &FakeHost) -> Vec<serde_json::Value> {
    host.file_text(host_paths().state_log(ID).to_str().unwrap())
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

#[test]
fn build_stages_nvreg_conf_passes_env_verifies_artifact_and_delivers_record() {
    let params = sample_nvreg();
    let expected_conf = nvreg::conf_file(&params);
    let host = official_scene(params.clone(), true);
    put_build_output_with_nvreg(&host, NEW_BYTES, Some(expected_conf.as_bytes()));
    host.put_text(
        "/proc/driver/nvidia/params",
        &realistic_580_proc_params(Some("1"), Some("2"), ""),
    );

    // Run build::build directly first to inspect staged /in/nvm-nvreg.conf before cleanup,
    // plus verify check_gpu_unlock(..., false) never rejects nvm-nvreg.conf.
    let mut state = persisted(&host);
    state.phase = Some(Phase::Build);
    let mut ctx = runner::RunCtx {
        host: Arc::new(host.clone()),
        paths: host_paths(),
        id: ID.into(),
        state,
        build_deadline: None,
    };
    host.mkdir(ctx.paths.state_log(ID).parent().unwrap().to_str().unwrap());
    let env = host.build_env().unwrap();
    build::build(&mut ctx, &env, "gcc-12").expect("build with nvreg should succeed");

    // 1. /in/nvm-nvreg.conf was staged with exact canonical contents.
    let staged = host
        .file_text(&format!(
            "{HOST_DATA_DIR}/manager/tasks/{ID}/in/{}",
            nvreg::CONF_FILE_NAME
        ))
        .expect("/in/nvm-nvreg.conf staged");
    assert_eq!(staged, expected_conf);
    assert!(!staged.contains("softdep"));

    // 2. docker run passed NVM_NVREG_CONF=1 and did not pass NVM_GPU_UNLOCK.
    let build_run = host
        .argv_log()
        .into_iter()
        .find(|a| a[0] == "docker" && a[1] == "run")
        .expect("docker run");
    assert!(
        build_run.iter().any(|a| a == "NVM_NVREG_CONF=1"),
        "build argv: {build_run:?}"
    );
    assert!(!build_run.iter().any(|a| a.contains("GPU_UNLOCK")));

    // 3. Delivered record.json persists exact nvreg parameters.
    let delivered_row = host_paths().row_dir(&format!("{ID}-build"));
    let record: Record = serde_json::from_str(
        &host
            .file_text(delivered_row.join("record.json").to_str().unwrap())
            .expect("delivered record.json"),
    )
    .unwrap();
    assert_eq!(record.nvreg, params);

    // 4. Coexistence check: check_gpu_unlock(..., false) accepts image carrying nvm-nvreg.conf.
    put_build_output_with_nvreg(&host, NEW_BYTES, Some(expected_conf.as_bytes()));
    let artifact = build::check_artifact(&mut ctx, KERNEL).expect("artifact check");
    check_gpu_unlock(&mut ctx, KERNEL, &artifact)
        .expect("nvm-nvreg.conf must never trigger gpu_unlock_unexpected");
}

#[test]
fn default_build_stages_no_nvreg_conf_and_rejects_unexpected_conf_in_artifact() {
    let host = official_scene(NvregParams::default(), true);
    let unexpected = nvreg::conf_file(&sample_nvreg());
    put_build_output_with_nvreg(&host, NEW_BYTES, Some(unexpected.as_bytes()));

    let mut state = persisted(&host);
    state.phase = Some(Phase::Build);
    let mut ctx = runner::RunCtx {
        host: Arc::new(host.clone()),
        paths: host_paths(),
        id: ID.into(),
        state,
        build_deadline: None,
    };
    host.mkdir(ctx.paths.state_log(ID).parent().unwrap().to_str().unwrap());
    let env = host.build_env().unwrap();
    let err = build::build(&mut ctx, &env, "gcc-12").expect_err("unexpected conf must fail");
    assert_eq!(err.code, ErrorCode::BuildFailed);
    assert_eq!(err.params["reason"]["key"], BUILD_ARTIFACT_NVREG_UNEXPECTED);
    assert!(!host.exists(&format!(
        "{HOST_DATA_DIR}/manager/tasks/{ID}/in/{}",
        nvreg::CONF_FILE_NAME
    )));
    let build_run = host
        .argv_log()
        .into_iter()
        .find(|a| a[0] == "docker" && a[1] == "run")
        .expect("docker run");
    assert!(!build_run.iter().any(|a| a.contains("NVM_NVREG_CONF")));
    assert!(!host.exists(
        host_paths()
            .row_dir(&format!("{ID}-build"))
            .to_str()
            .unwrap()
    ));
}

#[test]
fn pre_delivery_rejects_missing_and_tampered_nvreg_conf_without_delivering_row() {
    for case in ["missing", "tampered"] {
        let params = sample_nvreg();
        let host = official_scene(params, true);
        match case {
            "missing" => put_build_output_with_nvreg(&host, NEW_BYTES, None),
            "tampered" => put_build_output_with_nvreg(
                &host,
                NEW_BYTES,
                Some(b"options nvidia NVreg_EnableResizableBar=0\n"),
            ),
            _ => unreachable!(),
        }
        let mut state = persisted(&host);
        state.phase = Some(Phase::Build);
        let mut ctx = runner::RunCtx {
            host: Arc::new(host.clone()),
            paths: host_paths(),
            id: ID.into(),
            state,
            build_deadline: None,
        };
        host.mkdir(ctx.paths.state_log(ID).parent().unwrap().to_str().unwrap());
        let env = host.build_env().unwrap();
        let err = build::build(&mut ctx, &env, "gcc-12").expect_err("invalid conf must fail");
        assert_eq!(err.code, ErrorCode::BuildFailed, "case={case}");
        assert_eq!(
            err.params["reason"]["key"], BUILD_ARTIFACT_NVREG_FILES,
            "case={case}"
        );
        assert!(
            !host.exists(
                host_paths()
                    .row_dir(&format!("{ID}-build"))
                    .to_str()
                    .unwrap()
            ),
            "case={case} must not deliver row"
        );
    }
}

#[test]
fn full_runner_official_update_passes_when_proc_params_match_without_sysfs_files() {
    let params = sample_nvreg();
    let conf = nvreg::conf_file(&params);
    let host = official_scene(params, true);
    put_build_output_with_nvreg(&host, NEW_BYTES, Some(conf.as_bytes()));
    host.put_text(
        "/proc/driver/nvidia/params",
        &realistic_580_proc_params(Some("1"), Some("2"), ""),
    );
    assert!(
        !host.exists("/sys/module/nvidia/parameters/NVreg_EnableResizableBar"),
        "580.178.04 open-module fixture must have no sysfs NVreg_* files"
    );

    assert_eq!(run(&host), std::process::ExitCode::SUCCESS);
    let state = persisted(&host);
    state.validate().expect("state validates");
    assert_eq!(state.status, Status::Succeeded, "error={:?}", state.error);
    assert_eq!(state.checks.len(), 1);
    let check = &state.checks[0];
    assert_eq!(check.pass, Pass::Update);
    assert!(check.passed);
    let nvreg = check.nvreg.as_ref().expect("nvreg check record");
    assert!(nvreg.ok);
    assert_eq!(nvreg.items.len(), 2);
    assert!(nvreg.items.iter().all(|i| i.ok));

    let lines = log_lines(&host);
    assert!(
        lines.iter().any(|l| {
            l["key"] == "log.check_item"
                && l["p"]["check_item"] == "nvreg"
                && l["p"]["passed"] == true
        }),
        "missing nvreg check_item log line: {lines:?}"
    );
}

#[test]
fn full_runner_auto_rolls_back_on_proc_params_mismatch_missing_duplicate_unreadable_and_malformed()
{
    for case in [
        "mismatch",
        "missing_file",
        "missing_key",
        "duplicate_key",
        "conflicting_duplicate_key",
        "unreadable",
        "malformed_value",
        "negative_value",
        "non_utf8",
    ] {
        let params = sample_nvreg();
        let conf = nvreg::conf_file(&params);
        let host = official_scene(params, true);
        put_build_output_with_nvreg(&host, NEW_BYTES, Some(conf.as_bytes()));
        match case {
            "mismatch" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(Some("0"), Some("2"), ""),
                );
            }
            "missing_file" => {}
            "missing_key" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(None, Some("2"), ""),
                );
            }
            "duplicate_key" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(Some("1"), Some("2"), "EnableResizableBar: 1\n"),
                );
            }
            "conflicting_duplicate_key" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(Some("1"), Some("2"), "EnableResizableBar: 0\n"),
                );
            }
            "unreadable" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(Some("1"), Some("2"), ""),
                );
                host.fail_read("/proc/driver/nvidia/params");
            }
            "malformed_value" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(Some("yes"), Some("2"), ""),
                );
            }
            "negative_value" => {
                host.put_text(
                    "/proc/driver/nvidia/params",
                    &realistic_580_proc_params(Some("-1"), Some("2"), ""),
                );
            }
            "non_utf8" => {
                host.put_file("/proc/driver/nvidia/params", vec![0xff, 0xfe, b'\n']);
            }
            _ => unreachable!(),
        }

        assert_eq!(run(&host), std::process::ExitCode::SUCCESS, "case={case}");
        let state = persisted(&host);
        state
            .validate()
            .unwrap_or_else(|e| panic!("case={case} state invalid: {e}"));
        assert_eq!(
            state.status,
            Status::StockRestored,
            "case={case} error={:?}",
            state.error
        );
        assert_eq!(state.checks.len(), 2, "case={case}");

        let update_check = &state.checks[0];
        assert_eq!(update_check.pass, Pass::Update, "case={case}");
        assert!(!update_check.passed, "case={case}");
        let nvreg = update_check
            .nvreg
            .as_ref()
            .expect("update check has nvreg record");
        assert!(!nvreg.ok, "case={case}");
        assert!(!nvreg.items[0].ok, "case={case}");
        match case {
            "missing_file" => assert_eq!(
                nvreg.items[0].observed,
                truenas_nvidia_driver_manager::task_state::ReadingJson::unknown(
                    REASON_FILE_MISSING
                ),
                "case={case}"
            ),
            "unreadable" => assert_eq!(
                nvreg.items[0].observed,
                truenas_nvidia_driver_manager::task_state::ReadingJson::unknown(
                    REASON_PERMISSION_DENIED
                ),
                "case={case}"
            ),
            "missing_key"
            | "duplicate_key"
            | "conflicting_duplicate_key"
            | "malformed_value"
            | "negative_value"
            | "non_utf8" => assert_eq!(
                nvreg.items[0].observed,
                truenas_nvidia_driver_manager::task_state::ReadingJson::unknown(
                    REASON_FORMAT_UNRECOGNIZED
                ),
                "case={case}"
            ),
            "mismatch" => assert_eq!(
                nvreg.items[0].observed,
                truenas_nvidia_driver_manager::task_state::ReadingJson::value(0),
                "case={case}"
            ),
            _ => unreachable!(),
        }

        let restore_check = &state.checks[1];
        assert_eq!(restore_check.pass, Pass::Restore, "case={case}");
        assert!(restore_check.passed, "case={case}");
        assert!(
            restore_check.nvreg.is_none(),
            "case={case} restore check must not carry nvreg"
        );
        assert_eq!(
            host.file(CANONICAL_PATH).unwrap(),
            OLD_BYTES.to_vec(),
            "case={case} canonical image restored"
        );
    }
}

#[test]
fn full_runner_fails_with_no_usable_original_on_nvreg_mismatch_without_original() {
    for case in ["mismatch", "missing_file", "duplicate_key"] {
        let params = sample_nvreg();
        let conf = nvreg::conf_file(&params);
        let host = official_scene(params, false);
        put_build_output_with_nvreg(&host, NEW_BYTES, Some(conf.as_bytes()));
        match case {
            "mismatch" => host.put_text(
                "/proc/driver/nvidia/params",
                &realistic_580_proc_params(Some("0"), Some("2"), ""),
            ),
            "missing_file" => {}
            "duplicate_key" => host.put_text(
                "/proc/driver/nvidia/params",
                &realistic_580_proc_params(Some("1"), Some("2"), "EnableResizableBar: 1\n"),
            ),
            _ => unreachable!(),
        }

        assert_eq!(run(&host), std::process::ExitCode::SUCCESS, "case={case}");
        let state = persisted(&host);
        state.validate().expect("state validates");
        assert_eq!(state.status, Status::Failed, "case={case}");
        assert_eq!(
            state.error.as_ref().map(|e| e.code.as_str()),
            Some(ErrorCode::NoUsableOriginal.as_str()),
            "case={case}"
        );
        assert_eq!(state.checks.len(), 1, "case={case}");
        assert!(!state.checks[0].passed, "case={case}");
        assert!(!state.checks[0].nvreg.as_ref().unwrap().ok, "case={case}");
    }
}

#[test]
fn full_runner_local_row_verifies_nvreg_and_rolls_back_on_mismatch() {
    for matching in [true, false] {
        let params = sample_nvreg();
        let host = FakeHost::new();
        host.remove_mount("/usr");
        host.add_mount("tank/ROOT/default/usr", "/usr", "zfs", "ro");
        host.put_file(CANONICAL_PATH, OLD_BYTES.to_vec());
        host.set_listing(CANONICAL_PATH, &canonical_listing(KERNEL, OLD_VERSION));
        host.put_link("/run/extensions/nvidia.raw", CANONICAL_PATH);
        host.set_driver_version(OLD_VERSION);
        host.load_module("nvidia", 0, &[]);

        let row_id = format!("{ID}-build");
        let row_dir = host_paths().row_dir(&row_id);
        let row_record = Record {
            kind: RowKind::Official,
            version: NEW_VERSION.into(),
            sha256: sha256_hex(NEW_BYTES),
            size: NEW_BYTES.len() as u64,
            target_kernel: KERNEL.into(),
            created_at: 2,
            fingerprint: None,
            original_of: None,
            keep: None,
            gpu_unlock_targets: Vec::new(),
            nvreg: params.clone(),
        };
        host.put_file(
            row_dir.join("nvidia.raw").to_str().unwrap(),
            NEW_BYTES.to_vec(),
        );
        host.put_text(
            row_dir.join("record.json").to_str().unwrap(),
            &serde_json::to_string(&row_record).unwrap(),
        );
        host.set_listing(
            row_dir.join("nvidia.raw").to_str().unwrap(),
            &canonical_listing(KERNEL, NEW_VERSION),
        );

        let orig_id = format!("{ID}-original");
        let orig_dir = host_paths().row_dir(&orig_id);
        let orig_record = Record {
            kind: RowKind::Original,
            version: OLD_VERSION.into(),
            sha256: sha256_hex(OLD_BYTES),
            size: OLD_BYTES.len() as u64,
            target_kernel: KERNEL.into(),
            created_at: 1,
            fingerprint: None,
            original_of: Some(drivers::OriginalOf {
                kernel: KERNEL.into(),
                truenas_version: TRUENAS_VERSION.into(),
            }),
            keep: Some(false),
            gpu_unlock_targets: Vec::new(),
            nvreg: NvregParams::default(),
        };
        host.put_file(
            orig_dir.join("nvidia.raw").to_str().unwrap(),
            OLD_BYTES.to_vec(),
        );
        host.put_text(
            orig_dir.join("record.json").to_str().unwrap(),
            &serde_json::to_string(&orig_record).unwrap(),
        );
        host.set_listing(
            orig_dir.join("nvidia.raw").to_str().unwrap(),
            &canonical_listing(KERNEL, OLD_VERSION),
        );

        let mut plan = sample_plan(PlanSource::Local {
            row_id,
            row_kind: RowKind::Official,
            fingerprint: None,
            sha256: row_record.sha256,
        });
        plan.version = NEW_VERSION.into();
        plan.original = OriginalChoice::AlreadySaved;
        plan.nvreg = params;
        let state = new_state(ID, 1, plan, Phase::ReadLoadedVersion);
        task_state::write(&host, &host_paths(), &state).unwrap();

        host.put_text(
            "/proc/driver/nvidia/params",
            &realistic_580_proc_params(Some(if matching { "1" } else { "0" }), Some("2"), ""),
        );

        let _runner = host.enter_runner_scope();
        let rc = runner::run_with(Arc::new(host.clone()) as Arc<dyn Host>, host_paths(), ID);
        assert_eq!(rc, std::process::ExitCode::SUCCESS);
        let state = persisted(&host);
        state.validate().expect("state validates");
        if matching {
            assert_eq!(state.status, Status::Succeeded, "error={:?}", state.error);
            assert!(state.checks[0].nvreg.as_ref().unwrap().ok);
        } else {
            assert_eq!(state.status, Status::StockRestored);
            assert!(!state.checks[0].nvreg.as_ref().unwrap().ok);
            assert!(state.checks[1].nvreg.is_none());
        }
    }
}
