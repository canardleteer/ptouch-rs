// SPDX-License-Identifier: GPL-3.0-or-later

use std::process::Command;

#[cfg(windows)]
#[test]
fn launches_usbprint_worker_before_parsing_server_arguments() {
    let output = Command::new(env!("CARGO_BIN_EXE_ptouch-server"))
        .arg("--ptouch-usbprint-worker")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
}

#[test]
fn arguments_override_environment() {
    let dir = tempfile::tempdir().unwrap();
    let from_env = dir.path().join("environment.toml");
    let from_flag = dir.path().join("argument.toml");
    let bin = env!("CARGO_BIN_EXE_ptouch-server");

    let output = Command::new(bin)
        .env("PTOUCH_SERVER_CONFIG", &from_env)
        .env("PTOUCH_SERVER_LISTEN", "127.0.0.1:0")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("environment.toml"));

    let output = Command::new(bin)
        .env("PTOUCH_SERVER_CONFIG", &from_env)
        .env("PTOUCH_SERVER_LISTEN", "invalid address")
        .arg("--config")
        .arg(from_flag)
        .args(["--listen", "127.0.0.1:0"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("argument.toml"));
}
