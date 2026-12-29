//! API integration tests for whitelisted `NVreg_*` module parameters:
//! plan validation, proprietary-only GSP gate, security headers/auth/CSRF,
//! confirmation warnings, Home status readouts, and Drivers metadata.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::*;
use serde_json::json;
use tower::ServiceExt;
use truenas_nvidia_driver_manager::codes::*;
use truenas_nvidia_driver_manager::drivers::Record;
use truenas_nvidia_driver_manager::nvreg::{self, NvregParams};
use truenas_nvidia_driver_manager::store::Paths;
use truenas_nvidia_driver_manager::task_state::RowKind;

const INDEX: &str = r#"<a href="580.178.04/">580.178.04</a>
<a href="570.211.01/">570.211.01</a>
<a href="470.256.02/">470.256.02</a>
"#;

const GTX_1080: u16 = 0x1b80; // ClosedOnly (proprietary kernel module on 580)
const RTX_4090: u16 = 0x2684; // Either (open kernel module on 580)
const RTX_5090: u16 = 0x2b85; // OpenOnly (open kernel module on 580)

async fn setup_with_gpu(gpu: Option<(&str, u16)>) -> (TestApp, String) {
    let host = default_host();
    prime_canonical(&host, "580.173.02");
    fake_host::prime_kernel_headers(&host, KERNEL);
    host.set_curl(CATALOG_URL, 200, INDEX.as_bytes());
    if let Some((addr, device)) = gpu {
        host.add_gpu(addr, device, Some("nvidia"));
    }
    signed_in_app(host).await
}

async fn fill_upload_group(app: &TestApp, cookie: &str, driver: &str) -> String {
    let (status, body) = post(app, "/api/uploads", json!({}), Some(cookie)).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let group = body["group_id"].as_str().unwrap().to_string();
    let run = format!(
        "#!/bin/sh\nlabel=\"NVIDIA Accelerated Graphics Driver for Linux-x86_64 {driver}\"\n"
    );
    let (s, b) = request_raw(
        app,
        Method::PUT,
        &format!("/api/uploads/{group}/files?name=NVIDIA-Linux-x86_64-{driver}.run"),
        run.into_bytes(),
        "application/octet-stream",
        Some(cookie),
    )
    .await;
    assert_eq!(s, StatusCode::OK, "{b}");
    for package in TOOLKIT_PACKAGES {
        app.host.set_dpkg_default(&format!(
            "Package: {package}\nVersion: 1.20.1-1\nArchitecture: amd64\n"
        ));
        let name = format!("{package}_1.20.1-1_amd64.deb");
        let (s, b) = request_raw(
            app,
            Method::PUT,
            &format!("/api/uploads/{group}/files?name={name}"),
            b"fake deb".to_vec(),
            "application/octet-stream",
            Some(cookie),
        )
        .await;
        assert_eq!(s, StatusCode::OK, "{b}");
    }
    group
}

fn assert_api_security_headers(headers: &axum::http::HeaderMap) {
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store"),
        "expected Cache-Control: no-store"
    );
    assert_eq!(
        headers
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert!(headers.contains_key(header::CONTENT_SECURITY_POLICY));
}

#[tokio::test]
async fn official_plan_accepts_whitelisted_params_and_persists_plan_with_warnings() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;
    let (status, body, headers) = request(
        &app,
        Method::POST,
        "/api/plans",
        Some(json!({
            "source": {
                "kind": "official",
                "version": "580.178.04",
                "gpus": ["0000:01:00.0"],
                "nvreg": {
                    "NVreg_EnableResizableBar": 1,
                    "NVreg_DynamicPowerManagement": 2,
                    "NVreg_EnableStreamMemOPs": 1,
                    "NVreg_EnableGpuFirmware": 0,
                }
            }
        })),
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_api_security_headers(&headers);
    assert_eq!(body["result"], "ready");
    let warnings = body["dialog"]["confirmation"]["warnings"]
        .as_array()
        .expect("warnings array");
    assert!(
        warnings.contains(&json!({
            "key": "confirm.nvreg",
            "params": {
                "params": "NVreg_EnableResizableBar=1, NVreg_DynamicPowerManagement=2, NVreg_EnableStreamMemOPs=1, NVreg_EnableGpuFirmware=0"
            }
        })),
        "warnings: {warnings:?}"
    );
    assert!(
        warnings.contains(&json!({"key": "confirm.nvreg_rebar_bios", "params": {}})),
        "warnings: {warnings:?}"
    );
    assert!(
        warnings.contains(&json!({"key": "confirm.nvreg_dpm_pr3", "params": {}})),
        "warnings: {warnings:?}"
    );

    let plan_id = body["plan_id"].as_str().unwrap();
    let (status, submitted) = post_task(&app, &cookie, plan_id, "skip").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
    let task_id = submitted["task_id"].as_str().unwrap();
    let state: serde_json::Value = serde_json::from_slice(
        &app.host
            .file(&format!("/var/lib/nvm/manager/state/{task_id}.json"))
            .expect("state file"),
    )
    .unwrap();
    assert_eq!(state["plan"]["kernel_module_type"], "proprietary");
    assert_eq!(
        state["plan"]["nvreg"],
        json!({
            "NVreg_EnableResizableBar": 1,
            "NVreg_DynamicPowerManagement": 2,
            "NVreg_EnableStreamMemOPs": 1,
            "NVreg_EnableGpuFirmware": 0,
        })
    );
    app.host.wait_for_units(std::time::Duration::from_secs(5));
}

#[tokio::test]
async fn conditional_warnings_omit_rebar_bios_and_dpm_pr3_when_not_applicable() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", RTX_4090))).await;
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "official",
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": {
                "NVreg_EnableResizableBar": 0,
                "NVreg_EnableStreamMemOPs": 1
            }
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let warnings = body["dialog"]["confirmation"]["warnings"]
        .as_array()
        .unwrap();
    assert!(
        warnings.contains(&json!({
            "key": "confirm.nvreg",
            "params": {"params": "NVreg_EnableResizableBar=0, NVreg_EnableStreamMemOPs=1"}
        })),
        "warnings: {warnings:?}"
    );
    assert!(!warnings
        .iter()
        .any(|w| w["key"] == "confirm.nvreg_rebar_bios"));
    assert!(!warnings.iter().any(|w| w["key"] == "confirm.nvreg_dpm_pr3"));
}

#[tokio::test]
async fn invalid_ranges_wrong_types_and_local_nvreg_are_rejected_with_400() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;
    let bad_payloads = vec![
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableResizableBar": 2}}),
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableResizableBar": -1}}),
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_DynamicPowerManagement": 4}}),
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableStreamMemOPs": 2}}),
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableGpuFirmware": 2}}),
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableResizableBar": "1"}}),
        json!({"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableResizableBar": true}}),
        json!({"kind": "local", "row_id": "20260928T101530Z-3f9a0c12-build", "nvreg": {"NVreg_EnableResizableBar": 1}}),
    ];
    for source in bad_payloads {
        let (status, body) = post_plan(&app, &cookie, source.clone()).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "source={source} body={body}"
        );
        assert_eq!(
            body["error"], "request.invalid",
            "source={source} body={body}"
        );
    }
    assert!(app.ctx.plan.lock().unwrap().0.is_none());
}

#[tokio::test]
async fn positional_array_nvreg_payloads_are_rejected_on_official_and_upload_before_precheck() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;
    let group = fill_upload_group(&app, &cookie, "580.178.04").await;

    for bad_nvreg in [json!([1]), json!([]), json!([1, 2, 1, null])] {
        for source in [
            json!({
                "kind": "official",
                "version": "580.178.04",
                "gpus": ["0000:01:00.0"],
                "nvreg": bad_nvreg.clone(),
            }),
            json!({
                "kind": "upload",
                "group_id": group.clone(),
                "version": "580.178.04",
                "gpus": ["0000:01:00.0"],
                "nvreg": bad_nvreg.clone(),
            }),
        ] {
            let (status, body) = post_plan(&app, &cookie, source.clone()).await;
            assert_eq!(
                status,
                StatusCode::BAD_REQUEST,
                "source={source} body={body}"
            );
            assert_eq!(
                body["error"], "request.invalid",
                "source={source} body={body}"
            );
        }
    }
    assert!(
        app.ctx.plan.lock().unwrap().0.is_none(),
        "PlanSlot must stay untouched after rejected array nvreg payloads"
    );

    // Also verify rejection occurs at JSON decode before host precheck: an unprimed catalog and a
    // nonexistent upload group would return 409/422 if precheck ran, not 400 request.invalid.
    let unprimed_host = default_host();
    prime_canonical(&unprimed_host, "580.173.02");
    unprimed_host.add_gpu("0000:01:00.0", GTX_1080, Some("nvidia"));
    let (unprimed_app, unprimed_cookie) = signed_in_app(unprimed_host).await;
    for source in [
        json!({
            "kind": "official",
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": [1],
        }),
        json!({
            "kind": "upload",
            "group_id": "20260928T101530Z-missing00",
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": [1, 2, 1, null],
        }),
    ] {
        let (status, body) = post_plan(&unprimed_app, &unprimed_cookie, source.clone()).await;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "source={source} body={body}"
        );
        assert_eq!(
            body["error"], "request.invalid",
            "source={source} body={body}"
        );
    }
    assert!(unprimed_app.ctx.plan.lock().unwrap().0.is_none());
}

#[tokio::test]
async fn excluded_and_banned_parameters_are_rejected_at_api_boundary() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;
    let forbidden = [
        ("NVreg_UsePageAttributeTable", json!(1)),
        ("NVreg_TemporaryFilePath", json!("/tmp")),
        ("NVreg_RegistryDwords", json!("PowerMizerEnable=0x1")),
        ("NVreg_RegistryDwordsPerDevice", json!("pci=0x1")),
        ("NVreg_InitializeSystemMemoryAllocations", json!(0)),
        ("NVreg_EnableDbgBreakpoint", json!(1)),
        ("NVreg_ModifyDeviceFiles", json!(0)),
        ("NVreg_DeviceFileUID", json!(0)),
        ("NVreg_DeviceFileGID", json!(0)),
        ("NVreg_DeviceFileMode", json!(438)),
        ("NVreg_RestrictProfilingToAdminUsers", json!(0)),
        ("NVreg_EnableDebuggerInterface", json!(1)),
        ("NVreg_UnknownFlag", json!(1)),
    ];
    for (key, value) in forbidden {
        let mut nvreg = serde_json::Map::new();
        nvreg.insert(key.into(), value);
        let (status, body) = post_plan(
            &app,
            &cookie,
            json!({
                "kind": "official",
                "version": "580.178.04",
                "gpus": ["0000:01:00.0"],
                "nvreg": nvreg,
            }),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "key={key} body={body}");
        assert_eq!(body["error"], "request.invalid", "key={key} body={body}");
    }
    assert!(app.ctx.plan.lock().unwrap().0.is_none());
}

#[tokio::test]
async fn enable_gpu_firmware_is_gated_to_proprietary_builds_only() {
    // 1. Proprietary build (GTX 1080 ClosedOnly on 580) accepts both 0 and 1.
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;
    for val in [0, 1] {
        let (status, body) = post_plan(
            &app,
            &cookie,
            json!({
                "kind": "official",
                "version": "580.178.04",
                "gpus": ["0000:01:00.0"],
                "nvreg": {"NVreg_EnableGpuFirmware": val}
            }),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "val={val} body={body}");
    }

    // 2. Open module build (RTX 4090 Either on 580) rejects 0 and 1, accepts other safe params.
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", RTX_4090))).await;
    for val in [0, 1] {
        let (status, body) = post_plan(
            &app,
            &cookie,
            json!({
                "kind": "official",
                "version": "580.178.04",
                "gpus": ["0000:01:00.0"],
                "nvreg": {"NVreg_EnableGpuFirmware": val}
            }),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "val={val} body={body}"
        );
        assert_eq!(
            body["error"], "plan.source_invalid.nvreg_proprietary_only",
            "val={val} body={body}"
        );
    }
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "official",
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": {"NVreg_EnableResizableBar": 1, "NVreg_DynamicPowerManagement": 2}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // 3. OpenOnly GPU (RTX 5090) rejects NVreg_EnableGpuFirmware.
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", RTX_5090))).await;
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "official",
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": {"NVreg_EnableGpuFirmware": 0}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "plan.source_invalid.nvreg_proprietary_only");

    // 4. Empty GPU list (module_type == None) rejects NVreg_EnableGpuFirmware.
    let (app, cookie) = setup_with_gpu(None).await;
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "official",
            "version": "580.178.04",
            "gpus": [],
            "nvreg": {"NVreg_EnableGpuFirmware": 0}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "plan.source_invalid.nvreg_proprietary_only");

    // 5. Branch < 555 (470.256.02, module_type == None) rejects NVreg_EnableGpuFirmware.
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "official",
            "version": "470.256.02",
            "gpus": [],
            "nvreg": {"NVreg_EnableGpuFirmware": 0}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "plan.source_invalid.nvreg_proprietary_only");
}

#[tokio::test]
async fn upload_source_accepts_valid_nvreg_and_enforces_proprietary_gate() {
    // Open-module upload rejects NVreg_EnableGpuFirmware, accepts StreamMemOPs.
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", RTX_4090))).await;
    let group = fill_upload_group(&app, &cookie, "580.178.04").await;
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "upload",
            "group_id": group,
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": {"NVreg_EnableGpuFirmware": 0}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], "plan.source_invalid.nvreg_proprietary_only");

    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "upload",
            "group_id": group,
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": {"NVreg_EnableStreamMemOPs": 1}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["result"], "ready");

    // Proprietary upload accepts NVreg_EnableGpuFirmware.
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;
    let group = fill_upload_group(&app, &cookie, "580.178.04").await;
    let (status, body) = post_plan(
        &app,
        &cookie,
        json!({
            "kind": "upload",
            "group_id": group,
            "version": "580.178.04",
            "gpus": ["0000:01:00.0"],
            "nvreg": {"NVreg_EnableGpuFirmware": 0}
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let plan_id = body["plan_id"].as_str().unwrap();
    let (status, submitted) = post_task(&app, &cookie, plan_id, "skip").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
    let task_id = submitted["task_id"].as_str().unwrap();
    let state: serde_json::Value = serde_json::from_slice(
        &app.host
            .file(&format!("/var/lib/nvm/manager/state/{task_id}.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        state["plan"]["nvreg"],
        json!({"NVreg_EnableGpuFirmware": 0})
    );
    app.host.wait_for_units(std::time::Duration::from_secs(5));
}

#[tokio::test]
async fn api_security_posture_enforces_auth_csrf_body_limit_and_no_store() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", GTX_1080))).await;

    // Unauthenticated requests -> 401 + no-store
    for (method, uri, body) in [
        (
            Method::POST,
            "/api/plans",
            Some(
                json!({"source": {"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableResizableBar": 1}}}),
            ),
        ),
        (Method::GET, "/api/home", None),
        (Method::GET, "/api/drivers", None),
    ] {
        let (status, resp, headers) = request(&app, method, uri, body, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri} {resp}");
        assert_eq!(resp["error"], "auth.required");
        assert_api_security_headers(&headers);
    }

    // Missing, null, and foreign Origin -> 403 auth.origin_mismatch + no-store
    for origin in [None, Some("null"), Some("http://evil.example:8199")] {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri("/api/plans")
            .header(header::HOST, "nas.example:8199")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, format!("nvm_session={cookie}"))
            .header("x-nvm-token", token_for(&cookie).unwrap());
        if let Some(origin) = origin {
            builder = builder.header(header::ORIGIN, origin);
        }
        let req = builder
            .body(Body::from(
                json!({"source": {"kind": "official", "version": "580.178.04", "gpus": ["0000:01:00.0"], "nvreg": {"NVreg_EnableResizableBar": 1}}}).to_string(),
            ))
            .unwrap();
        let response = app.router.clone().oneshot(req).await.unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
        assert_api_security_headers(response.headers());
        let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["error"], "auth.origin_mismatch");
    }

    // Oversized body (> 64 KiB) -> 413 request.too_large
    let padding = "x".repeat(JSON_BODY_LIMIT + 1024);
    let oversized =
        format!(r#"{{"source":{{"kind":"official","version":"{padding}","gpus":[]}}}}"#);
    let (status, body) = request_raw(
        &app,
        Method::POST,
        "/api/plans",
        oversized.into_bytes(),
        "application/json",
        Some(&cookie),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["error"], "request.too_large");
}

#[tokio::test]
async fn home_reports_nvreg_absent_active_mismatch_not_loaded_unreadable_and_malformed() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", RTX_4090))).await;

    // 1. Absent conf -> null
    let (status, body, headers) =
        request(&app, Method::GET, "/api/home", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_api_security_headers(&headers);
    assert!(body["nvreg"].is_null(), "{body}");

    // 2. Valid conf before /sys/module/nvidia exists -> not_loaded
    let params = NvregParams {
        enable_resizable_bar: Some(1),
        dynamic_power_management: Some(2),
        enable_stream_mem_ops: None,
        enable_gpu_firmware: None,
    };
    app.host
        .put_text(nvreg::CONF_HOST_PATH, &nvreg::conf_file(&params));
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"]["value"]["items"][0]["active"],
        json!({"not_loaded": true})
    );
    assert_eq!(body["nvreg"]["value"]["items"][0]["matched"], json!(false));

    // 3. Module directory exists, /proc/driver/nvidia/params missing -> reason.file_missing
    app.host.mkdir("/sys/module/nvidia");
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"]["value"]["items"][0]["active"],
        json!({"unknown": {"key": REASON_FILE_MISSING, "params": {}}})
    );
    assert_eq!(body["nvreg"]["value"]["items"][0]["matched"], json!(false));

    // 4. Active matching params via /proc/driver/nvidia/params (with NO sysfs NVreg_* files)
    app.host.put_text(
        "/proc/driver/nvidia/params",
        "ResmanDebugLevel: 4294967295\n\
         RegistryDwords: \"PerfLevelSrc=0x2222\"\n\
         EnableResizableBar: 1\n\
         DynamicPowerManagement: 2\n",
    );
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"],
        json!({
            "value": {
                "items": [
                    {
                        "name": "NVreg_EnableResizableBar",
                        "configured": 1,
                        "active": {"value": 1},
                        "matched": true,
                    },
                    {
                        "name": "NVreg_DynamicPowerManagement",
                        "configured": 2,
                        "active": {"value": 2},
                        "matched": true,
                    }
                ]
            }
        })
    );

    // 5. Mismatch on one param
    app.host.put_text(
        "/proc/driver/nvidia/params",
        "EnableResizableBar: 0\nDynamicPowerManagement: 2\n",
    );
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"]["value"]["items"][0]["active"],
        json!({"value": 0})
    );
    assert_eq!(body["nvreg"]["value"]["items"][0]["matched"], json!(false));
    assert_eq!(body["nvreg"]["value"]["items"][1]["matched"], json!(true));

    // 6. Missing target key and duplicate target key -> reason.format_unrecognized
    app.host
        .put_text("/proc/driver/nvidia/params", "DynamicPowerManagement: 2\n");
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"]["value"]["items"][0]["active"],
        json!({"unknown": {"key": REASON_FORMAT_UNRECOGNIZED, "params": {}}})
    );
    assert_eq!(body["nvreg"]["value"]["items"][1]["matched"], json!(true));

    app.host.put_text(
        "/proc/driver/nvidia/params",
        "EnableResizableBar: 1\nEnableResizableBar: 1\nDynamicPowerManagement: 2\n",
    );
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"]["value"]["items"][0]["active"],
        json!({"unknown": {"key": REASON_FORMAT_UNRECOGNIZED, "params": {}}})
    );
    assert_eq!(body["nvreg"]["value"]["items"][1]["matched"], json!(true));

    // 7. Unreadable /proc/driver/nvidia/params -> reason.permission_denied
    app.host.fail_read("/proc/driver/nvidia/params");
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body["nvreg"]["value"]["items"][0]["active"],
        json!({"unknown": {"key": REASON_PERMISSION_DENIED, "params": {}}})
    );
    assert_eq!(body["nvreg"]["value"]["items"][0]["matched"], json!(false));

    // 8. Malformed/banned conf -> unknown without breaking unrelated Home fields
    app.host.put_text(
        nvreg::CONF_HOST_PATH,
        "options nvidia NVreg_TemporaryFilePath=/tmp\n",
    );
    let (status, body) = get(&app, "/api/home", Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["nvreg"]["unknown"]["key"], REASON_FORMAT_UNRECOGNIZED);
    assert_eq!(body["kernel"]["value"], KERNEL);
}

#[tokio::test]
async fn drivers_and_local_plan_expose_and_carry_nvreg_metadata() {
    let (app, cookie) = setup_with_gpu(Some(("0000:01:00.0", RTX_4090))).await;
    let paths = Paths::new(CONTAINER_DATA_DIR);

    let plain_bytes = b"plain driver";
    let plain_id = "20260928T101530Z-11111111-build";
    let plain_dir = paths.row_dir(plain_id);
    app.host.put_file(
        plain_dir.join("nvidia.raw").to_str().unwrap(),
        plain_bytes.to_vec(),
    );
    app.host.put_text(
        plain_dir.join("record.json").to_str().unwrap(),
        &serde_json::to_string(&Record {
            kind: RowKind::Official,
            version: "580.178.04".into(),
            sha256: sha256_hex(plain_bytes),
            size: plain_bytes.len() as u64,
            target_kernel: KERNEL.into(),
            created_at: 1,
            fingerprint: None,
            original_of: None,
            keep: None,
            gpu_unlock_targets: Vec::new(),
            nvreg: NvregParams::default(),
        })
        .unwrap(),
    );

    let nvreg_bytes = b"nvreg driver";
    let nvreg_id = "20260928T101531Z-22222222-build";
    let nvreg_dir = paths.row_dir(nvreg_id);
    let configured = NvregParams {
        enable_resizable_bar: Some(1),
        dynamic_power_management: Some(2),
        enable_stream_mem_ops: None,
        enable_gpu_firmware: None,
    };
    app.host.put_file(
        nvreg_dir.join("nvidia.raw").to_str().unwrap(),
        nvreg_bytes.to_vec(),
    );
    app.host.put_text(
        nvreg_dir.join("record.json").to_str().unwrap(),
        &serde_json::to_string(&Record {
            kind: RowKind::Official,
            version: "580.178.04".into(),
            sha256: sha256_hex(nvreg_bytes),
            size: nvreg_bytes.len() as u64,
            target_kernel: KERNEL.into(),
            created_at: 2,
            fingerprint: None,
            original_of: None,
            keep: None,
            gpu_unlock_targets: Vec::new(),
            nvreg: configured.clone(),
        })
        .unwrap(),
    );

    let broken_id = "20260928T101532Z-33333333-build";
    let broken_dir = paths.row_dir(broken_id);
    app.host.put_text(
        broken_dir.join("record.json").to_str().unwrap(),
        "{not json",
    );

    let (status, body, headers) =
        request(&app, Method::GET, "/api/drivers", None, Some(&cookie)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_api_security_headers(&headers);
    let rows = body["rows"].as_array().unwrap();
    let find = |id: &str| rows.iter().find(|r| r["id"] == id).unwrap();
    assert_eq!(find(plain_id)["nvreg"], json!({}));
    assert_eq!(
        find(nvreg_id)["nvreg"],
        json!({"NVreg_EnableResizableBar": 1, "NVreg_DynamicPowerManagement": 2})
    );
    assert!(find(broken_id)["nvreg"].is_null());

    // Local plan carries row's nvreg into confirmation warnings and persisted Plan.
    let (status, plan) =
        post_plan(&app, &cookie, json!({"kind": "local", "row_id": nvreg_id})).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    let warnings = plan["dialog"]["confirmation"]["warnings"]
        .as_array()
        .unwrap();
    assert!(warnings.contains(&json!({
        "key": "confirm.nvreg",
        "params": {"params": "NVreg_EnableResizableBar=1, NVreg_DynamicPowerManagement=2"}
    })));
    assert!(warnings.contains(&json!({"key": "confirm.nvreg_rebar_bios", "params": {}})));
    assert!(warnings.contains(&json!({"key": "confirm.nvreg_dpm_pr3", "params": {}})));

    let plan_id = plan["plan_id"].as_str().unwrap();
    let (status, submitted) = post_task(&app, &cookie, plan_id, "skip").await;
    assert_eq!(status, StatusCode::ACCEPTED, "{submitted}");
    let task_id = submitted["task_id"].as_str().unwrap();
    let state: serde_json::Value = serde_json::from_slice(
        &app.host
            .file(&format!("/var/lib/nvm/manager/state/{task_id}.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        state["plan"]["nvreg"],
        json!({"NVreg_EnableResizableBar": 1, "NVreg_DynamicPowerManagement": 2})
    );
    app.host.wait_for_units(std::time::Duration::from_secs(5));
}
