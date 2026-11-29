//! Records which commit Homing was built from, so `homing version` and
//! `homing status` can tell an old running daemon from a new install.

use std::process::Command;

fn main() {
    let build = Command::new("git")
        .args(["describe", "--always", "--dirty", "--exclude", "*"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    println!("cargo:rustc-env=HOMING_BUILD={build}");
    println!("cargo:rerun-if-changed=build.rs");
    for f in [".git/HEAD", ".git/index", ".git/refs/heads"] {
        if std::path::Path::new(f).exists() {
            println!("cargo:rerun-if-changed={f}");
        }
    }
}
