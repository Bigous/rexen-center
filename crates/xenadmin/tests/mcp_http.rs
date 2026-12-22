//! `rexencenter --mcp --http` itself, where it must not serve: an address
//! the configuration does not allow, and a machine without a keyring. (The
//! tests never write to the user's keyring, so the transport is tested in
//! `crates/xen-mcp/tests/http.rs`.)

use std::process::{Command, Output, Stdio};

fn run(name: &str, args: &[&str]) -> Output {
    let dir = std::env::temp_dir().join(format!("rexencenter-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_rexencenter"))
        .args(args)
        .env("REXENCENTER_CONFIG_DIR", &dir)
        .env(
            "REXENCENTER_KEYRING_SERVICE",
            format!("rexen-center-test-http-{}", std::process::id()),
        )
        // No Secret Service answers here.
        .env("DBUS_SESSION_BUS_ADDRESS", "unix:path=/nonexistent/bus")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

#[test]
fn an_address_other_machines_reach_is_refused_with_the_reason() {
    let out = run("http-remote", &["--mcp", "--http", "0.0.0.0:0"]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("`allow_remote = true`"), "{stderr}");
    assert!(out.stdout.is_empty());
}

/// Only Linux can be without a keyring.
#[cfg(target_os = "linux")]
#[test]
fn without_a_keyring_there_is_an_error_and_no_token() {
    for args in [
        &["--mcp", "--http"][..],
        &["--mcp-token"],
        &["--mcp-token", "--rotate"],
    ] {
        let out = run("http-keyring", args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("keyring, which cannot be used"), "{stderr}");
        assert!(!stderr.contains("listening"), "{stderr}");
        assert!(out.stdout.is_empty(), "{args:?}");
    }
}
