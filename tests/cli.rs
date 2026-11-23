//! End-to-end tests of the binary against the mock backend. No GPU required.

use assert_cmd::Command;
use predicates::prelude::*;

fn vramble() -> Command {
    let mut cmd = Command::cargo_bin("vramble").unwrap();
    // Keep the host environment from leaking into tests.
    for var in [
        "VRAMBLE_BACKEND",
        "VRAMBLE_NVML_LIB",
        "VRAMBLE_MOCK_FIXTURE",
        "VRAMBLE_MOCK_SEED",
        "VRAMBLE_CONFIG",
        "VRAMBLE_LOG",
    ] {
        cmd.env_remove(var);
    }
    cmd
}

fn mock() -> Command {
    let mut cmd = vramble();
    cmd.args(["--backend", "mock"]);
    cmd
}

fn stdout_of(cmd: &mut Command) -> String {
    let out = cmd.assert().success().get_output().stdout.clone();
    String::from_utf8(out).unwrap()
}

#[test]
fn help_lists_subcommands() {
    vramble()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("snapshot"))
        .stdout(predicate::str::contains("check"))
        .stdout(predicate::str::contains("--backend").not());
}

#[test]
fn version_flag() {
    vramble()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::starts_with("vramble "));
}

#[test]
fn snapshot_table() {
    insta::assert_snapshot!(stdout_of(mock().arg("snapshot")));
}

#[test]
fn snapshot_table_no_procs_single_gpu() {
    insta::assert_snapshot!(stdout_of(mock().args([
        "snapshot",
        "--no-procs",
        "--gpu",
        "1"
    ])));
}

#[test]
fn snapshot_json() {
    let out = stdout_of(mock().args(["snapshot", "--json"]));
    let mut value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(value["timestamp_ms"].as_u64().unwrap() > 1_700_000_000_000);
    value["timestamp_ms"] = "[timestamp]".into();
    insta::assert_json_snapshot!(value);
}

#[test]
fn snapshot_json_random_walk_is_valid() {
    let out = stdout_of(mock().args(["--mock-seed", "9", "snapshot", "--json"]));
    let value: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(value["gpus"].as_array().unwrap().len(), 2);
}

#[test]
fn snapshot_from_fixture_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("one.json");
    let fixture = serde_json::json!({
        "devices": [{"index": 0, "uuid": "GPU-x", "name": "Fixture GPU",
                     "mem_total_bytes": 1073741824u64, "driver_version": "1.0", "cuda_version": null}],
        "frames": [[{"index": 0, "uuid": "GPU-x", "util_gpu_pct": null, "util_mem_pct": null,
                     "mem_used_bytes": 0, "mem_total_bytes": 1073741824u64, "temperature_c": null,
                     "power_w": null, "power_limit_w": null, "fan_pct": null, "clock_sm_mhz": null,
                     "clock_mem_mhz": null, "pstate": null, "ecc_errors": null}]]
    });
    std::fs::write(&path, fixture.to_string()).unwrap();
    let out = stdout_of(mock().arg("--mock-fixture").arg(&path).arg("snapshot"));
    insta::assert_snapshot!(out);
}

#[test]
fn unknown_gpu_is_usage_error() {
    mock()
        .args(["snapshot", "--gpu", "7"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains(
            "no GPU with index 7 (available: 0, 1)",
        ));
}

#[test]
fn bad_flag_is_usage_error() {
    vramble().args(["snapshot", "--bogus"]).assert().code(2);
    vramble()
        .args(["tui", "--interval", "soon"])
        .assert()
        .code(2);
}

#[test]
fn check_with_mock_succeeds() {
    let out = stdout_of(mock().arg("check"));
    insta::assert_snapshot!(out);
}

#[test]
fn missing_nvml_exits_3_with_hint() {
    vramble()
        .args(["--nvml-lib", "/nonexistent/libnvidia-ml.so.1", "snapshot"])
        .assert()
        .code(3)
        .stderr(predicate::str::contains("NVML not found"))
        .stderr(predicate::str::contains("--backend mock"));
    vramble()
        .args(["--nvml-lib", "/nonexistent/libnvidia-ml.so.1", "check"])
        .assert()
        .code(3)
        .stdout(predicate::str::contains("✗ backend"));
}

#[test]
fn backend_can_come_from_env() {
    vramble()
        .env("VRAMBLE_BACKEND", "mock")
        .arg("snapshot")
        .assert()
        .success()
        .stdout(predicate::str::contains("NVIDIA A2"));
}

#[test]
fn tui_without_terminal_is_usage_error() {
    mock()
        .arg("tui")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("needs a terminal"));
}

#[test]
fn tui_with_missing_config_file_is_usage_error() {
    mock()
        .args(["--config", "/nonexistent/vramble.toml", "tui"])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("/nonexistent/vramble.toml"));
}

#[test]
fn tui_rejects_invalid_config() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "interval = \"10ms\"\n").unwrap();
    mock()
        .arg("--config")
        .arg(&path)
        .arg("tui")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("at least 100ms"));
}
