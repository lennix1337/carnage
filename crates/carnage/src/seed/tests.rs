use super::*;
use std::time::{Duration, UNIX_EPOCH};

fn set_mtime_secs(path: &Path, secs: u64) {
    #[allow(clippy::disallowed_types)]
    let f = fs::OpenOptions::new().write(true).open(path).unwrap();
    let times = fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(secs));
    f.set_times(times).unwrap();
}

#[test]
fn parse_lock_allowlists_only_immutable_registry_and_git_crates() {
    let lock = r#"
version = 4

[[package]]
name = "my-app"
version = "0.1.0"
dependencies = ["serde", "local-dep", "dual-crate"]

[[package]]
name = "local-dep"
version = "0.1.0"

[[package]]
name = "serde"
version = "1.0.219"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "git-dep"
version = "0.2.0"
source = "git+https://github.com/example/git-dep#deadbeef"

[[package]]
name = "dual-crate"
version = "0.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "dual-crate"
version = "0.2.0"
"#;
    let sets = parse_lock_packages(lock);
    assert!(sets.immutable.contains("serde"));
    assert!(sets.immutable.contains("git-dep"));
    assert!(!sets.immutable.contains("my-app"));
    assert!(!sets.immutable.contains("local-dep"));
    assert!(!sets.immutable.contains("dual-crate"));
    assert!(sets.mutable.contains("dual-crate"));
    assert!(sets.mutable.contains("my-app"));
    assert!(sets.mutable.contains("local-dep"));
}

#[test]
fn artifact_allowlist_matches_normalized_names_and_rejects_local() {
    let allow = normalized_allowlist(&LockPackageSets {
        immutable: BTreeSet::from([
            "proc-macro2".to_string(),
            "serde_json".to_string(),
            "libc".to_string(),
            "libbz2-rs-sys".to_string(),
            "Inflector".to_string(),
        ]),
        mutable: BTreeSet::new(),
    });
    assert!(artifact_matches_allowlist(
        "libproc_macro2-0123456789abcdef.rlib",
        &allow
    ));
    assert!(artifact_matches_allowlist(
        "proc-macro2-0123456789abcdef",
        &allow
    ));
    assert!(artifact_matches_allowlist(
        "libserde_json-abcdef0123456789.rmeta",
        &allow
    ));
    // Regression tests for crates whose own name starts with `lib` or uses mixed case:
    assert!(artifact_matches_allowlist("libc-0123456789abcdef", &allow));
    assert!(artifact_matches_allowlist(
        "liblibc-0123456789abcdef.rlib",
        &allow
    ));
    assert!(artifact_matches_allowlist(
        "libbz2-rs-sys-0123456789abcdef",
        &allow
    ));
    assert!(artifact_matches_allowlist(
        "liblibbz2_rs_sys-0123456789abcdef.rmeta",
        &allow
    ));
    assert!(artifact_matches_allowlist(
        "libinflector-0123456789abcdef.rlib",
        &allow
    ));
    assert!(artifact_matches_allowlist(
        "Inflector-0123456789abcdef",
        &allow
    ));
    assert!(!artifact_matches_allowlist(
        "libmy_app-0123456789abcdef.rlib",
        &allow
    ));
    assert!(!artifact_matches_allowlist("my-app", &allow));
}

#[test]
fn clone_tree_never_shares_inodes_and_isolates_mutations() {
    let base = env::temp_dir().join(format!("carnage_seed_iso_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let src = base.join("src");
    let dst = base.join("dst");
    fs::create_dir_all(src.join("debug/build/serde/abc")).unwrap();
    let src_file = src.join("debug/build/serde/abc/out.rlib");
    fs::write(&src_file, b"original-immutable-bytes").unwrap();

    let (method, files) = clone_tree(&src, &dst).unwrap();
    assert_eq!(files, 1);
    #[cfg(target_os = "macos")]
    assert_eq!(method, CloneMethod::ApfsClonefile);
    #[cfg(target_os = "linux")]
    assert!(matches!(
        method,
        CloneMethod::LinuxFiclone | CloneMethod::KernelCopy
    ));
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = method;

    let dst_file = dst.join("debug/build/serde/abc/out.rlib");
    assert_eq!(fs::read(&dst_file).unwrap(), b"original-immutable-bytes");

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        assert_ne!(
            fs::metadata(&src_file).unwrap().ino(),
            fs::metadata(&dst_file).unwrap().ino(),
            "clone_tree must never create hardlinks"
        );
    }

    fs::write(&dst_file, b"mutated-worktree-bytes").unwrap();
    assert_eq!(fs::read(&src_file).unwrap(), b"original-immutable-bytes");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn sanitize_seed_strips_workspace_and_incremental_keeps_registry() {
    let base = env::temp_dir().join(format!("carnage_seed_san_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let t = base.join("target");
    fs::create_dir_all(t.join("debug/build/serde/0123456789abcdef")).unwrap();
    fs::create_dir_all(t.join("debug/build/my-app/fedcba9876543210")).unwrap();
    fs::create_dir_all(t.join("debug/incremental/my-app-123")).unwrap();
    fs::write(t.join("debug/build/serde/0123456789abcdef/lib.rlib"), b"ok").unwrap();
    fs::write(t.join("debug/build/my-app/fedcba9876543210/lib.rlib"), b"ws").unwrap();
    fs::write(t.join("debug/incremental/my-app-123/s.bin"), b"inc").unwrap();
    fs::write(t.join("debug/.cargo-lock"), b"").unwrap();
    fs::write(t.join("debug/my-app"), b"bin").unwrap();

    let pkgs = LockPackageSets {
        immutable: BTreeSet::from(["serde".to_string()]),
        mutable: BTreeSet::from(["my-app".to_string()]),
    };
    let (kept, stripped, _bytes, files) = sanitize_seed_dir(&t, "debug", &pkgs).unwrap();
    assert_eq!(kept, 1);
    assert_eq!(stripped, 1);
    assert_eq!(files, 1);
    assert!(t.join("debug/build/serde/0123456789abcdef/lib.rlib").exists());
    assert!(!t.join("debug/build/my-app").exists());
    assert!(!t.join("debug/incremental").exists());
    assert!(!t.join("debug/.cargo-lock").exists());
    assert!(!t.join("debug/my-app").exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn seed_nemesis_catches_older_broken_worktree_and_vendored_path_dep() {
    let base = env::temp_dir().join(format!("carnage_seed_nem_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let wt1 = base.join("wt1");
    let wt_bad_app = base.join("wt_bad_app");
    let wt_bad_vend = base.join("wt_bad_vend");

    for (wt, app_src, vend_src) in [
        (
            &wt1,
            "pub fn f() -> i32 { vend::v() + 1 }\n",
            "pub fn v() -> i32 { 41 }\n",
        ),
        (
            &wt_bad_app,
            "pub fn f() -> i32 { \"OLDER_BROKEN_APP\" }\n",
            "pub fn v() -> i32 { 41 }\n",
        ),
        (
            &wt_bad_vend,
            "pub fn f() -> i32 { vend::v() + 1 }\n",
            "pub fn v() -> i32 { \"OLDER_BROKEN_VEND\" }\n",
        ),
    ] {
        fs::create_dir_all(wt.join("src")).unwrap();
        fs::create_dir_all(wt.join("third_party/vend/src")).unwrap();
        fs::write(
            wt.join("Cargo.toml"),
            "[workspace]\nmembers = [\".\"]\nexclude = [\"third_party\"]\n\n\
             [package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
             [dependencies]\nvend = { path = \"third_party/vend\" }\n",
        )
        .unwrap();
        fs::write(
            wt.join("third_party/vend/Cargo.toml"),
            "[package]\nname = \"vend\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(wt.join("src/lib.rs"), app_src).unwrap();
        fs::write(wt.join("third_party/vend/src/lib.rs"), vend_src).unwrap();
    }
    set_mtime_secs(&wt_bad_app.join("src/lib.rs"), 1_700_000_000);
    set_mtime_secs(&wt_bad_vend.join("third_party/vend/src/lib.rs"), 1_700_000_000);

    let st1 = Command::new("cargo")
        .args(["check", "--offline"])
        .current_dir(&wt1)
        .env("RUSTC_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WRAPPER", "")
        .output()
        .unwrap();
    assert!(st1.status.success());

    let lock_str = fs::read_to_string(wt1.join("Cargo.lock")).unwrap();
    fs::write(wt_bad_app.join("Cargo.lock"), &lock_str).unwrap();
    fs::write(wt_bad_vend.join("Cargo.lock"), &lock_str).unwrap();
    let pkgs = parse_lock_packages(&lock_str);

    let seed_dir = base.join("seed");
    clone_tree(&wt1.join("target"), &seed_dir).unwrap();
    sanitize_seed_dir(&seed_dir, "debug", &pkgs).unwrap();

    for (label, wt) in [("older broken app", &wt_bad_app), ("older broken vend", &wt_bad_vend)] {
        clone_tree(&seed_dir, &wt.join("target")).unwrap();
        let st = Command::new("cargo")
            .args(["check", "--offline"])
            .current_dir(wt)
            .env("RUSTC_WRAPPER", "")
            .env("CARGO_BUILD_RUSTC_WRAPPER", "")
            .output()
            .unwrap();
        assert!(!st.status.success(), "SOUNDNESS FAILURE: {label} returned rc=0!");
    }

    let _ = fs::remove_dir_all(&base);
}
