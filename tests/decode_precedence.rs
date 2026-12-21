//! Regression tests for effective per-camera decode precedence.
//!
//! `RTSP_DECODE` is process-global, so each env case runs in a child test
//! process instead of mutating the test process environment.
use std::env;
use std::fs;
use std::process::Command;

use rtsp_service::config::Config;
use rtsp_service::hostprofile::DecodePref;
use rtsp_service::pipeline::manager::CameraManager;

const CHILD_TEST: &str = "child_load_and_manager_receive_effective_decode";

#[test]
fn absent_env_uses_explicit_camera_preference_over_root() {
    run_case(None, "sw", "nvmm", "sw", "nvmm");
}

#[test]
fn absent_env_falls_back_from_auto_camera_to_root() {
    run_case(None, "sw", "auto", "sw", "sw");
}

#[test]
fn absent_env_keeps_auto_when_root_and_camera_are_auto() {
    run_case(None, "auto", "auto", "auto", "auto");
}

#[test]
fn valid_env_overrides_explicit_camera_and_root() {
    run_case(Some("nvmm"), "sw", "sw", "nvmm", "nvmm");
}

#[test]
fn valid_auto_env_is_an_override() {
    run_case(Some("auto"), "sw", "nvmm", "auto", "auto");
}

#[test]
fn invalid_env_is_ignored_for_auto_camera() {
    run_case(Some("bogus"), "sw", "auto", "sw", "sw");
}

#[test]
fn invalid_env_is_ignored_for_explicit_camera() {
    run_case(Some("bogus"), "sw", "nvmm", "sw", "nvmm");
}

fn run_case(
    env_decode: Option<&str>,
    root: &str,
    camera: &str,
    expected_root: &str,
    expected_camera: &str,
) {
    let exe = env::current_exe().expect("current test executable");
    let mut command = Command::new(exe);
    command
        .arg("--ignored")
        .arg("--exact")
        .arg(CHILD_TEST)
        .arg("--nocapture")
        .env("RTSP_TEST_CHILD", "1")
        .env("RTSP_TEST_ROOT", root)
        .env("RTSP_TEST_CAMERA", camera)
        .env("RTSP_TEST_EXPECTED_ROOT", expected_root)
        .env("RTSP_TEST_EXPECTED_CAMERA", expected_camera)
        .env_remove("RTSP_SHM_DIR")
        .env_remove("RTSP_SOCKET_DIR")
        .env_remove("RTSP_RELAY_BIND")
        .env_remove("RTSP_RELAY_PORT");
    match env_decode {
        Some(value) => {
            command.env("RTSP_DECODE", value);
        }
        None => {
            command.env_remove("RTSP_DECODE");
        }
    }

    let output = command.output().expect("run child test process");
    assert!(
        output.status.success(),
        "child test failed (RTSP_DECODE={env_decode:?}, root={root}, camera={camera})\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

/// Runs only through `run_case`; a direct `cargo test -- --ignored` is a no-op.
#[test]
#[ignore = "spawned by parent tests to isolate RTSP_DECODE"]
fn child_load_and_manager_receive_effective_decode() {
    if env::var_os("RTSP_TEST_CHILD").is_none() {
        return;
    }

    let root = env::var("RTSP_TEST_ROOT").expect("RTSP_TEST_ROOT");
    let camera = env::var("RTSP_TEST_CAMERA").expect("RTSP_TEST_CAMERA");
    let expected_root: DecodePref = env::var("RTSP_TEST_EXPECTED_ROOT")
        .expect("RTSP_TEST_EXPECTED_ROOT")
        .parse()
        .expect("valid expected root decode");
    let expected_camera: DecodePref = env::var("RTSP_TEST_EXPECTED_CAMERA")
        .expect("RTSP_TEST_EXPECTED_CAMERA")
        .parse()
        .expect("valid expected camera decode");

    let dir = env::temp_dir().join(format!("rtsp-decode-precedence-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    let yaml_path = dir.join("cameras.yaml");
    let yaml = format!(
        "relay_socket_dir: \"{}\"\nshm_dir: \"{}\"\ndecode: {root}\ncameras:\n  - id: cam-1\n    name: Test\n    rtsp_url: \"rtsp://127.0.0.1:1/test\"\n    enabled: false\n    decode: {camera}\n",
        dir.join("sock").display(),
        dir.join("shm").display(),
    );
    fs::write(&yaml_path, yaml).expect("write test config");

    let cfg = Config::load(&yaml_path).expect("load test config");
    assert_eq!(
        cfg.decode,
        expected_root,
        "unexpected root decode with RTSP_DECODE={:?}",
        env::var("RTSP_DECODE").ok()
    );
    assert_eq!(
        cfg.cameras[0].decode, expected_camera,
        "Config::load returned raw camera decode instead of effective preference"
    );

    let manager = CameraManager::new(&cfg).expect("create camera manager");
    let desired = manager.store.desired("cam-1").expect("seeded camera");
    assert_eq!(
        desired.decode, expected_camera,
        "CameraManager seeded raw camera decode instead of effective preference"
    );

    let _ = fs::remove_dir_all(&dir);
}
