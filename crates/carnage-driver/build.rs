use std::env;
use std::process::Command;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(carnage_rustc_1_103)");
    println!("cargo:rerun-if-env-changed=RUSTC");

    let rustc = env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
    let Ok(out) = Command::new(rustc).arg("--version").output() else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let version = String::from_utf8_lossy(&out.stdout);
    // Expected format: "rustc 1.103.0-nightly (...)"
    let Some(ver_token) = version.split_whitespace().nth(1) else {
        return;
    };
    let ver_core = ver_token.split('-').next().unwrap_or(ver_token);
    let mut parts = ver_core.split('.');
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if major > 1 || (major == 1 && minor >= 103) {
        println!("cargo:rustc-cfg=carnage_rustc_1_103");
    }
}
