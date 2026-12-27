use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run {program}: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !output.status.success() {
        return Err(format!("{program} exited with {}: {stderr}", output.status));
    }
    Ok(if stdout.is_empty() { stderr } else { stdout })
}

fn find_workspace_root() -> PathBuf {
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut dir = cwd.as_path();
    loop {
        if dir.join("Cargo.toml").is_file() && dir.join("crates").is_dir() {
            return dir.to_path_buf();
        }
        match dir.parent() {
            Some(parent) => dir = parent,
            None => return cwd,
        }
    }
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name == "target" || name.starts_with('.') {
                    continue;
                }
            }
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn count_unsafe_blocks(path: &Path) -> usize {
    let content = match fs::read_to_string(path) {
        Ok(c) => c,
        Err(_) => return 0,
    };
    let mut count = 0;
    for line in content.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("//") {
            continue;
        }
        let code = match trimmed.find("//") {
            Some(idx) => &trimmed[..idx],
            None => trimmed,
        };
        let mut search = code;
        while let Some(pos) = search.find("unsafe") {
            let before_ok = pos == 0
                || !search.as_bytes()[pos - 1].is_ascii_alphanumeric()
                    && search.as_bytes()[pos - 1] != b'_';
            let after = &search[pos + "unsafe".len()..];
            if before_ok && after.trim_start().starts_with('{') {
                count += 1;
            }
            search = after;
        }
    }
    count
}

fn parse_passed_count(output: &str) -> usize {
    let mut total = 0;
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("test result: ok. ") {
            if let Some(num_str) = rest.split_whitespace().next() {
                if let Ok(n) = num_str.parse::<usize>() {
                    total += n;
                }
            }
        }
    }
    total
}

fn main() {
    let root = find_workspace_root();
    println!("workspace: {}", root.display());

    match run_cmd("rustc", &["--version"]) {
        Ok(v) => println!("rustc: {v}"),
        Err(e) => println!("rustc: error ({e})"),
    }

    match run_cmd("cargo", &["--version"]) {
        Ok(v) => println!("cargo: {v}"),
        Err(e) => println!("cargo: error ({e})"),
    }

    let mut rs_files = Vec::new();
    let crates_dir = root.join("crates");
    if crates_dir.is_dir() {
        collect_rs_files(&crates_dir, &mut rs_files);
    } else {
        collect_rs_files(&root, &mut rs_files);
    }
    rs_files.sort();

    let mut unsafe_blocks = 0;
    let mut files_with_unsafe = 0;
    for file in &rs_files {
        let n = count_unsafe_blocks(file);
        if n > 0 {
            unsafe_blocks += n;
            files_with_unsafe += 1;
        }
    }
    println!(
        "unsafe_blocks: {unsafe_blocks} (across {files_with_unsafe}/{} .rs files in crates/)",
        rs_files.len()
    );

    match run_cmd("cargo", &["test", "--workspace"]) {
        Ok(out) => {
            let passed = parse_passed_count(&out);
            println!("tests_passed: {passed}");
        }
        Err(e) => {
            println!("tests_passed: error ({e})");
            std::process::exit(1);
        }
    }
}
