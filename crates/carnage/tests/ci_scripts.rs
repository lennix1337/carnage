#![cfg(unix)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn run_classify(event: &str, base_sha: &str, repo: &Path) -> String {
    let script = repo_root().join(".github/scripts/classify-docs-only.sh");
    let out = Command::new(&script)
        .args([event, base_sha, repo.to_str().unwrap()])
        .output()
        .expect("run classify-docs-only.sh");
    assert!(
        out.status.success(),
        "classify-docs-only.sh failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn classify_docs_only_script_handles_docs_code_non_pr_empty_and_missing_base() {
    let dir = std::env::temp_dir().join(format!("carnage_ci_classify_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("docs")).unwrap();
    fs::create_dir_all(dir.join("src")).unwrap();

    git(&dir, &["init", "-q"]);
    fs::write(dir.join("README.md"), "v1\n").unwrap();
    fs::write(dir.join("src/lib.rs"), "pub fn a() {}\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "base"]);
    let base_sha = git(&dir, &["rev-parse", "HEAD"]);

    // 1. Empty diff fails closed.
    assert_eq!(run_classify("pull_request", &base_sha, &dir), "docs_only=false");

    // 2. Docs-only PR diff returns docs_only=true.
    fs::write(dir.join("README.md"), "v2\n").unwrap();
    fs::write(dir.join("docs/guide.md"), "hi\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "docs"]);
    assert_eq!(run_classify("pull_request", &base_sha, &dir), "docs_only=true");

    // 3. Non-PR event always returns docs_only=false even on a docs-only diff.
    assert_eq!(run_classify("push", &base_sha, &dir), "docs_only=false");

    // 4. Unreachable base SHA fails closed (no remote origin to fetch).
    assert_eq!(
        run_classify("pull_request", "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef", &dir),
        "docs_only=false"
    );

    // 5. Mixed docs + Rust code diff returns docs_only=false.
    fs::write(dir.join("src/lib.rs"), "pub fn a() { let _ = 1; }\n").unwrap();
    git(&dir, &["add", "."]);
    git(&dir, &["commit", "-q", "-m", "code"]);
    assert_eq!(run_classify("pull_request", &base_sha, &dir), "docs_only=false");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn restore_seed_script_noops_when_missing_and_forwards_all_workspaces() {
    use std::os::unix::fs::PermissionsExt;

    let script = repo_root().join(".github/scripts/restore-seed.sh");
    let dir = std::env::temp_dir().join(format!("carnage_ci_restore_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    // 1. Missing binary is a clean exit-0 no-op.
    let missing = dir.join("missing-carnage");
    let st = Command::new(&script)
        .args(["debug", "."])
        .env("CARNAGE_CI_BIN", &missing)
        .output()
        .expect("run restore-seed.sh with missing bin");
    assert!(st.status.success());
    assert!(st.stdout.is_empty());

    // 2. Present binary receives `seed restore -w <ws1> -w <ws2> --profile <profile>`.
    let fake = dir.join("fake-carnage");
    fs::write(&fake, "#!/usr/bin/env bash\nprintf '%s\\n' \"$@\"\n").unwrap();
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();

    let out = Command::new(&script)
        .args(["release", ".", "benchmarks/blood/1brc"])
        .env("CARNAGE_CI_BIN", &fake)
        .output()
        .expect("run restore-seed.sh with fake bin");
    assert!(out.status.success());
    let argv: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
    assert_eq!(
        argv,
        vec![
            "seed",
            "restore",
            "-w",
            ".",
            "-w",
            "benchmarks/blood/1brc",
            "--profile",
            "release"
        ]
    );

    let _ = fs::remove_dir_all(&dir);
}
