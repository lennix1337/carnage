use std::collections::BTreeSet;
use std::ffi::CString;
use std::fs;
use std::path::Path;
use std::process::Command;

use quote::ToTokens;
use syn::{FnArg, Item, ItemFn, Pat, ReturnType, Type};

use crate::gate::check_fn_isolation_eligibility;
use crate::workspace::WorkspaceState;

type PatchSlotFn = unsafe extern "C" fn(*const u8, usize, usize) -> i32;
type RunTestFn = unsafe extern "C" fn(*const u8, usize) -> i32;

/// Warm resident dlopen'd test runner dylib supporting atomic in-place function patching
/// and call-graph-scoped test execution on darwin_arm64 / Linux.
pub struct HotRunner {
    handle: *mut libc::c_void,
    patch_handles: Vec<*mut libc::c_void>,
    patch_seq: u64,
    has_cranelift_backend: bool,
    patch_slot: PatchSlotFn,
    run_test: RunTestFn,
    pub patchable_fns: BTreeSet<String>,
    pub registered_tests: BTreeSet<String>,
}

unsafe impl Send for HotRunner {}

/// Recursively copy non-`.rs` asset files (e.g. `flags.json` for `include_str!`) from `src_dir`
/// into `dst_src_dir`, preserving subdirectory structure.
fn copy_src_assets(src_dir: &Path, dst_src_dir: &Path) {
    let Ok(entries) = fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let dst = dst_src_dir.join(&name);
        if path.is_dir() {
            let _ = fs::create_dir_all(&dst);
            copy_src_assets(&path, &dst);
        } else if path.extension().and_then(|s| s.to_str()) != Some("rs") {
            let _ = fs::copy(&path, &dst);
        }
    }
}

/// Strip `[[example]]`, `[[bench]]`, `[[bin]]`, and `[[test]]` sections from a shadow
/// member's `Cargo.toml`, disable Cargo's auto-discovery of non-lib targets, and merge
/// non-cyclic `[dev-dependencies]` into `[dependencies]` so `cargo build --lib` with
/// `--cfg test` resolves test-only crates without introducing dependency cycles.
#[cfg(test)]
fn sanitize_member_manifest(raw: &str) -> String {
    sanitize_member_manifest_with_dev_deps(raw, &BTreeSet::new())
}

fn sanitize_member_manifest_with_dev_deps(raw: &str, cyclic_deps: &BTreeSet<String>) -> String {
    let mut existing_deps = BTreeSet::new();
    let mut dev_dep_lines = Vec::new();
    let mut in_deps = false;
    let mut in_dev_deps = false;
    let mut has_deps_section = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_deps = trimmed == "[dependencies]";
            in_dev_deps = trimmed == "[dev-dependencies]";
            if in_deps {
                has_deps_section = true;
            }
            if let Some(sub) = trimmed
                .strip_prefix("[dependencies.")
                .and_then(|s| s.strip_suffix(']'))
            {
                existing_deps.insert(sub.trim().to_string());
            }
            continue;
        }
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, _)) = trimmed.split_once('=') {
            let key = k.trim();
            if in_deps {
                existing_deps.insert(key.to_string());
            } else if in_dev_deps && !cyclic_deps.contains(key) {
                dev_dep_lines.push((key.to_string(), line.to_string()));
            }
        }
    }

    let extra_deps: Vec<String> = dev_dep_lines
        .into_iter()
        .filter(|(k, _)| !existing_deps.contains(k))
        .map(|(_, line)| line)
        .collect();

    let mut out = String::with_capacity(raw.len() + 256);
    let mut skip_section = false;
    let mut injected_auto = false;
    let mut injected_dev_deps = false;
    let mut current_in_deps = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if current_in_deps && !injected_dev_deps && !extra_deps.is_empty() {
                for dep in &extra_deps {
                    out.push_str(dep);
                    out.push('\n');
                }
                injected_dev_deps = true;
            }
            current_in_deps = trimmed == "[dependencies]";
            if let Some(sub) = trimmed
                .strip_prefix("[dev-dependencies.")
                .and_then(|s| s.strip_suffix(']'))
            {
                let dep_name = sub.trim();
                if existing_deps.contains(dep_name) || cyclic_deps.contains(dep_name) {
                    skip_section = true;
                } else {
                    skip_section = false;
                    out.push_str(&format!("[dependencies.{dep_name}]\n"));
                }
                continue;
            }
            skip_section = matches!(
                trimmed,
                "[[example]]" | "[[bench]]" | "[[bin]]" | "[[test]]" | "[dev-dependencies]"
            );
            if !skip_section {
                out.push_str(line);
                out.push('\n');
                if trimmed == "[package]" && !injected_auto {
                    out.push_str("autobins = false\n");
                    out.push_str("autoexamples = false\n");
                    out.push_str("autotests = false\n");
                    out.push_str("autobenches = false\n");
                    injected_auto = true;
                }
            }
            continue;
        }
        if skip_section {
            continue;
        }
        // Avoid duplicate keys if the original manifest already set auto* flags.
        if trimmed.starts_with("autobins")
            || trimmed.starts_with("autoexamples")
            || trimmed.starts_with("autotests")
            || trimmed.starts_with("autobenches")
        {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }

    if !injected_dev_deps && !extra_deps.is_empty() {
        if !has_deps_section {
            out.push_str("\n[dependencies]\n");
        }
        for dep in &extra_deps {
            out.push_str(dep);
            out.push('\n');
        }
    }
    out
}

/// Extract `[workspace.package]`, `[workspace.dependencies]`, and `[patch.*]` sections
/// from the real root `Cargo.toml`, rewriting relative `path = "..."` entries to absolute paths.
fn extract_root_workspace_sections(root: &Path) -> String {
    let Ok(raw) = fs::read_to_string(root.join("Cargo.toml")) else {
        return String::new();
    };
    let mut out = String::new();
    let mut keep = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            keep = trimmed == "[workspace.package]"
                || trimmed == "[workspace.dependencies]"
                || trimmed.starts_with("[patch.");
        }
        if keep {
            if let Some(pos) = line.find("path = \"") {
                let start = pos + 8;
                if let Some(end_rel) = line[start..].find('"') {
                    let rel_path = &line[start..start + end_rel];
                    if !Path::new(rel_path).is_absolute() {
                        let abs = root.join(rel_path);
                        out.push_str(&line[..start]);
                        out.push_str(&abs.display().to_string());
                        out.push_str(&line[start + end_rel..]);
                        out.push('\n');
                        continue;
                    }
                }
            }
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

impl Drop for HotRunner {
    fn drop(&mut self) {
        for h in self.patch_handles.drain(..) {
            if !h.is_null() {
                unsafe {
                    libc::dlclose(h);
                }
            }
        }
        if !self.handle.is_null() {
            unsafe {
                libc::dlclose(self.handle);
            }
        }
    }
}

impl HotRunner {
    /// Build (once per interface hash) and dlopen the shadow hot-runner dylib inside `.brs/hot_runner/`.
    pub fn build_and_load(state: &WorkspaceState) -> Result<Self, String> {
        let shadow_root = state.root.join(".brs").join("hot_runner");
        let crates_dir = shadow_root.join("crates");
        fs::create_dir_all(&crates_dir).map_err(|e| format!("create hot_runner dir: {e}"))?;

        let mut member_paths = Vec::new();
        let mut harness_deps = Vec::new();
        let mut patch_arms = Vec::new();
        let mut test_arms = Vec::new();
        let mut patchable_fns = BTreeSet::new();
        let mut registered_tests = BTreeSet::new();

        for (crate_name, cinfo) in &state.crates {
            if cinfo.is_bin_only {
                continue;
            }
            let rel_crate_dir = format!("crates/{crate_name}");
            let dst_crate_dir = shadow_root.join(&rel_crate_dir);
            let dst_src_dir = dst_crate_dir.join("src");
            fs::create_dir_all(&dst_src_dir).map_err(|e| format!("create shadow src: {e}"))?;

            // Copy & sanitize Cargo.toml (strip non-lib targets, merge non-cyclic dev-dependencies)
            let mut cyclic_deps = BTreeSet::new();
            cyclic_deps.insert(crate_name.clone());
            let mut stack = vec![crate_name.clone()];
            while let Some(cur) = stack.pop() {
                for (other_name, other_info) in &state.crates {
                    if other_info.deps.contains(&cur) && cyclic_deps.insert(other_name.clone()) {
                        stack.push(other_name.clone());
                    }
                }
            }
            let src_toml = cinfo.manifest_dir.join("Cargo.toml");
            let dst_toml = dst_crate_dir.join("Cargo.toml");
            let raw_toml = fs::read_to_string(&src_toml)
                .map_err(|e| format!("read {}: {e}", src_toml.display()))?;
            fs::write(
                &dst_toml,
                sanitize_member_manifest_with_dev_deps(&raw_toml, &cyclic_deps),
            )
            .map_err(|e| format!("write {}: {e}", dst_toml.display()))?;

            // Copy & instrument src/lib.rs (and any sibling .rs files)
            let lib_src = fs::read_to_string(&cinfo.src_root)
                .map_err(|e| format!("read {}: {e}", cinfo.src_root.display()))?;
            let transformed = transform_crate_lib(
                crate_name,
                &cinfo.lib_name,
                &lib_src,
                &mut patch_arms,
                &mut test_arms,
                &mut patchable_fns,
                &mut registered_tests,
            )?;
            fs::write(dst_src_dir.join("lib.rs"), transformed)
                .map_err(|e| format!("write shadow lib.rs: {e}"))?;

            // Copy any other .rs files verbatim, preserving nested module subdirectory layout.
            let src_dir = cinfo.src_root.parent().unwrap_or(&cinfo.manifest_dir);
            for rs in &cinfo.rs_files {
                if rs != &cinfo.src_root {
                    if let Ok(rel) = rs.strip_prefix(src_dir) {
                        let dst_file = dst_src_dir.join(rel);
                        if let Some(parent) = dst_file.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::copy(rs, dst_file);
                    } else if let Some(fname) = rs.file_name() {
                        let _ = fs::copy(rs, dst_src_dir.join(fname));
                    }
                }
            }
            // Copy non-.rs assets (e.g. JSON/TOML/data files used by `include_str!` / `include_bytes!`).
            copy_src_assets(src_dir, &dst_src_dir);

            member_paths.push(format!("    \"{rel_crate_dir}\","));
            harness_deps.push(format!("{crate_name} = {{ path = \"../{crate_name}\" }}"));
        }

        // Write __brs_harness cdylib crate
        let harness_dir = crates_dir.join("__brs_harness");
        let harness_src = harness_dir.join("src");
        fs::create_dir_all(&harness_src).map_err(|e| format!("create harness src: {e}"))?;
        member_paths.push("    \"crates/__brs_harness\",".to_string());

        let harness_toml = format!(
            "[package]\nname = \"__brs_harness\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\n{}\n",
            harness_deps.join("\n")
        );
        fs::write(harness_dir.join("Cargo.toml"), harness_toml)
            .map_err(|e| format!("write harness Cargo.toml: {e}"))?;

        let harness_lib = format!(
            r#"use std::sync::atomic::Ordering;

#[no_mangle]
pub extern "C" fn brs_patch_slot(name_ptr: *const u8, name_len: usize, fn_ptr: usize) -> i32 {{
    let name = unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len)) }};
    match name {{
{patch_cases}
        _ => -1,
    }}
}}

#[no_mangle]
pub extern "C" fn brs_run_test(name_ptr: *const u8, name_len: usize) -> i32 {{
    let name = unsafe {{ std::str::from_utf8_unchecked(std::slice::from_raw_parts(name_ptr, name_len)) }};
    let res = std::panic::catch_unwind(|| {{
        match name {{
{test_cases}
            _ => return -1,
        }}
        0
    }});
    match res {{
        Ok(code) => code,
        Err(_) => 1,
    }}
}}
"#,
            patch_cases = patch_arms.join("\n"),
            test_cases = test_arms.join("\n"),
        );
        fs::write(harness_src.join("lib.rs"), harness_lib)
            .map_err(|e| format!("write harness lib.rs: {e}"))?;

        let extra_ws_sections = extract_root_workspace_sections(&state.root);
        let ws_toml = format!(
            "[workspace]\nresolver = \"2\"\nmembers = [\n{}\n]\n\n{}",
            member_paths.join("\n"),
            extra_ws_sections
        );
        fs::write(shadow_root.join("Cargo.toml"), ws_toml)
            .map_err(|e| format!("write shadow Cargo.toml: {e}"))?;

        // Preserve Cargo.lock if present so dependency versions match the real workspace.
        let root_lock = state.root.join("Cargo.lock");
        if root_lock.exists() {
            let _ = fs::copy(&root_lock, shadow_root.join("Cargo.lock"));
        }

        // Symlink non-member top-level workspace directories (e.g. `third_party/`) so
        // `include_dir!("$CARGO_MANIFEST_DIR/../../third_party/...")` and similar macros resolve.
        symlink_root_assets(&state.root, &shadow_root);

        // Build the hot-runner cdylib, passing `--cfg test` ONLY to workspace member crates via
        // `RUSTC_WORKSPACE_WRAPPER` (never global `RUSTFLAGS`, so crates.io deps like `hashbrown`
        // are completely unaffected while workspace `#[cfg(test)]` struct fields/impls compile).
        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let run_harness_build = || {
            let mut build_cmd = Command::new("cargo");
            build_cmd.args(["build", "-p", "__brs_harness"]);
            for flag in crate::check::cargo_lock_offline_flags(&state.root) {
                if flag != "--locked" {
                    build_cmd.arg(flag);
                }
            }
            // On macOS, default CC to /usr/bin/clang when unset so non-Apple cc wrappers (e.g. zig cc)
            // do not inject `___ubsan_handle_add_overflow` into C deps during cdylib linking.
            if cfg!(target_os = "macos")
                && std::env::var_os("CC").is_none()
                && Path::new("/usr/bin/clang").exists()
            {
                build_cmd.env("CC", "/usr/bin/clang");
            }
            build_cmd
                .env_remove("CARGO_TARGET_DIR")
                .env("RUSTC_WRAPPER", "")
                .env("CARGO_BUILD_RUSTC_WRAPPER", "")
                .env("RUSTC_WORKSPACE_WRAPPER", &exe)
                .env("CARNAGE_SHADOW_CFG_TEST", "1")
                .current_dir(&shadow_root)
                .output()
        };
        let mut out = run_harness_build().map_err(|e| format!("build hot_runner: {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            if stderr.contains("no such file or directory") && stderr.contains(".rlib") {
                // Recover from a stale/interrupted shadow target/debug/deps directory.
                let _ = fs::remove_dir_all(shadow_root.join("target"));
                out = run_harness_build().map_err(|e| format!("rebuild hot_runner: {e}"))?;
            }
        }
        if !out.status.success() {
            return Err(format!(
                "hot_runner build failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }

        let ext = if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        let dylib_path = shadow_root
            .join("target")
            .join("debug")
            .join(format!("lib__brs_harness.{ext}"));
        if !dylib_path.exists() {
            return Err(format!("missing hot_runner dylib: {}", dylib_path.display()));
        }

        let cpath = CString::new(dylib_path.to_string_lossy().as_bytes())
            .map_err(|e| format!("dylib path cstr: {e}"))?;
        let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            let err = unsafe {
                let p = libc::dlerror();
                if p.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(format!("dlopen failed: {err}"));
        }

        let sym_patch = CString::new("brs_patch_slot").unwrap();
        let sym_test = CString::new("brs_run_test").unwrap();
        let patch_raw = unsafe { libc::dlsym(handle, sym_patch.as_ptr()) };
        let test_raw = unsafe { libc::dlsym(handle, sym_test.as_ptr()) };
        if patch_raw.is_null() || test_raw.is_null() {
            unsafe { libc::dlclose(handle) };
            return Err("dlsym failed for brs_patch_slot or brs_run_test".into());
        }

        let patch_slot: PatchSlotFn = unsafe { std::mem::transmute(patch_raw) };
        let run_test: RunTestFn = unsafe { std::mem::transmute(test_raw) };

        let has_cranelift_backend = Command::new("rustc")
            .args(["-Z", "codegen-backend=cranelift", "--version"])
            .output()
            .is_ok_and(|o| o.status.success());

        Ok(Self {
            handle,
            patch_handles: Vec::new(),
            patch_seq: 0,
            has_cranelift_backend,
            patch_slot,
            run_test,
            patchable_fns,
            registered_tests,
        })
    }

    /// Path B: Compile an arbitrary concrete function (e.g. `&str`, `Result`, structs) with real
    /// `rustc` (using `-Z codegen-backend=cranelift` when available) into a tiny single-crate
    /// patch dylib, `dlopen` it, and return the exact `rustc`-ABI function pointer as `usize`.
    pub fn compile_rustc_patch(
        &mut self,
        state: &WorkspaceState,
        crate_name: &str,
        qual_fn: &str,
    ) -> Result<usize, String> {
        let cinfo = state
            .crates
            .get(crate_name)
            .ok_or_else(|| format!("unknown crate {crate_name}"))?;
        let bare_fn = qual_fn.rsplit("::").next().unwrap_or(qual_fn);
        let shadow_root = state.root.join(".brs").join("hot_runner");
        let dst_crate_dir = shadow_root.join("crates").join(crate_name);
        let dst_src_dir = dst_crate_dir.join("src");
        fs::create_dir_all(&dst_src_dir).map_err(|e| format!("create patch src: {e}"))?;

        self.patch_seq += 1;
        let seq = self.patch_seq;
        let sym_name = format!("__brs_patch_addr_{seq}");

        // Write the un-instrumented edited lib.rs plus a tiny C-ABI getter returning the fn ptr.
        let lib_src = fs::read_to_string(&cinfo.src_root)
            .map_err(|e| format!("read {}: {e}", cinfo.src_root.display()))?;
        let patched_lib = format!(
            "{lib_src}\n\n#[no_mangle]\npub extern \"C\" fn {sym_name}() -> usize {{\n    {bare_fn} as usize\n}}\n"
        );
        fs::write(dst_src_dir.join("lib.rs"), patched_lib)
            .map_err(|e| format!("write patch lib.rs: {e}"))?;

        // Copy any sibling .rs files so multi-file crates stay in sync.
        let src_dir = cinfo.src_root.parent().unwrap_or(&cinfo.manifest_dir);
        for rs in &cinfo.rs_files {
            if rs != &cinfo.src_root
                && let Ok(rel) = rs.strip_prefix(src_dir)
            {
                let dst_file = dst_src_dir.join(rel);
                if let Some(parent) = dst_file.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(rs, dst_file);
            }
        }

        // Write a minimal cdylib wrapper crate `__brs_patch` depending only on `crate_name`.
        let patch_crate_dir = shadow_root.join("crates").join("__brs_patch");
        let patch_src_dir = patch_crate_dir.join("src");
        fs::create_dir_all(&patch_src_dir).map_err(|e| format!("create __brs_patch: {e}"))?;
        let patch_toml = format!(
            "[package]\nname = \"__brs_patch\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[lib]\ncrate-type = [\"cdylib\"]\n\n[dependencies]\n{crate_name} = {{ path = \"../{crate_name}\" }}\n"
        );
        fs::write(patch_crate_dir.join("Cargo.toml"), patch_toml)
            .map_err(|e| format!("write __brs_patch Cargo.toml: {e}"))?;
        fs::write(
            patch_src_dir.join("lib.rs"),
            format!("pub use {}::{sym_name};\n", cinfo.lib_name),
        )
        .map_err(|e| format!("write __brs_patch lib.rs: {e}"))?;

        // Ensure `__brs_patch` is listed in shadow workspace members.
        let ws_toml_path = shadow_root.join("Cargo.toml");
        let ws_toml = fs::read_to_string(&ws_toml_path)
            .map_err(|e| format!("read shadow Cargo.toml: {e}"))?;
        if !ws_toml.contains("\"crates/__brs_patch\"") {
            let updated = ws_toml.replace(
                "\"crates/__brs_harness\",",
                "\"crates/__brs_harness\",\n    \"crates/__brs_patch\",",
            );
            fs::write(&ws_toml_path, updated)
                .map_err(|e| format!("update shadow Cargo.toml: {e}"))?;
        }

        let exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "-p", "__brs_patch"]);
        for flag in crate::check::cargo_lock_offline_flags(&state.root) {
            if flag != "--locked" {
                cmd.arg(flag);
            }
        }
        if cfg!(target_os = "macos")
            && std::env::var_os("CC").is_none()
            && Path::new("/usr/bin/clang").exists()
        {
            cmd.env("CC", "/usr/bin/clang");
        }
        if self.has_cranelift_backend {
            cmd.env("RUSTFLAGS", "-Z codegen-backend=cranelift");
        }
        let out = cmd
            .env_remove("CARGO_TARGET_DIR")
            .env("RUSTC_WRAPPER", "")
            .env("CARGO_BUILD_RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", &exe)
            .env("CARNAGE_SHADOW_CFG_TEST", "1")
            .current_dir(&shadow_root)
            .output()
            .map_err(|e| format!("build __brs_patch: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "__brs_patch build failed:\n{}",
                String::from_utf8_lossy(&out.stderr)
            ));
        }

        let ext = if cfg!(target_os = "macos") { "dylib" } else { "so" };
        let built_path = shadow_root
            .join("target")
            .join("debug")
            .join(format!("lib__brs_patch.{ext}"));
        let unique_path = shadow_root
            .join("target")
            .join("debug")
            .join(format!("lib__brs_patch_{seq}.{ext}"));
        fs::copy(&built_path, &unique_path)
            .map_err(|e| format!("copy patch dylib: {e}"))?;

        let cpath = CString::new(unique_path.to_string_lossy().as_bytes())
            .map_err(|e| format!("patch dylib cstr: {e}"))?;
        let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
        if handle.is_null() {
            return Err("dlopen __brs_patch failed".into());
        }
        self.patch_handles.push(handle);

        let csym = CString::new(sym_name.as_str()).map_err(|e| format!("csym: {e}"))?;
        let sym = unsafe { libc::dlsym(handle, csym.as_ptr()) };
        if sym.is_null() {
            return Err(format!("missing symbol {sym_name} in __brs_patch"));
        }
        let getter: extern "C" fn() -> usize = unsafe { std::mem::transmute(sym) };
        Ok(getter())
    }

    /// Atomically patch a function slot in-place with a Cranelift native function pointer.
    pub fn patch(&self, qual_fn_name: &str, ptr: usize) -> Result<(), String> {
        let code = unsafe { (self.patch_slot)(qual_fn_name.as_ptr(), qual_fn_name.len(), ptr) };
        if code == 0 {
            Ok(())
        } else {
            Err(format!("unknown patch slot: {qual_fn_name}"))
        }
    }

    /// Execute a single real Rust test function in-process inside the warm runner.
    /// Returns `Ok(true)` on pass, `Ok(false)` on test failure/panic, `Err` if unknown.
    pub fn run_test(&self, qualified_test_name: &str) -> Result<bool, String> {
        let code = unsafe {
            (self.run_test)(qualified_test_name.as_ptr(), qualified_test_name.len())
        };
        match code {
            0 => Ok(true),
            1 => Ok(false),
            _ => Err(format!("unknown test in hot runner: {qualified_test_name}")),
        }
    }
}

fn scalar_type_name(ty: &Type) -> Option<&'static str> {
    if let Type::Path(tp) = ty {
        if tp.path.is_ident("i64") {
            return Some("i64");
        }
        if tp.path.is_ident("i32") {
            return Some("i32");
        }
        if tp.path.is_ident("u64") {
            return Some("u64");
        }
        if tp.path.is_ident("bool") {
            return Some("bool");
        }
    }
    None
}

/// Extract `(param_names, param_types, ret_type)` for any concrete scalar function
/// supported by `cranelift_cache.rs` (`i64`, `i32`, `u64`, `bool`).
fn scalar_fn_sig(item_fn: &ItemFn) -> Option<(Vec<String>, Vec<&'static str>, &'static str)> {
    let ret_ty = match &item_fn.sig.output {
        ReturnType::Type(_, ty) => scalar_type_name(ty)?,
        ReturnType::Default => return None,
    };
    let mut names = Vec::new();
    let mut types = Vec::new();
    for input in &item_fn.sig.inputs {
        match input {
            FnArg::Typed(pat_ty) => {
                let ty_name = scalar_type_name(&pat_ty.ty)?;
                if let Pat::Ident(pi) = pat_ty.pat.as_ref() {
                    names.push(pi.ident.to_string());
                    types.push(ty_name);
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some((names, types, ret_ty))
}

/// Extract `(param_names, param_type_tokens, ret_type_tokens)` for any concrete non-scalar
/// top-level function (e.g. `&str`, `Result`, structs) so `HotRunner` can hot-patch it via
/// Path B (real `rustc` / `rustc_codegen_cranelift` dylib) using native Rust `fn(...) -> ...` ABI.
fn arbitrary_fn_sig(item_fn: &ItemFn) -> Option<(Vec<String>, Vec<String>, String)> {
    let ret_ty = match &item_fn.sig.output {
        ReturnType::Type(_, ty) => ty.to_token_stream().to_string(),
        ReturnType::Default => "()".to_string(),
    };
    let mut names = Vec::new();
    let mut types = Vec::new();
    for input in &item_fn.sig.inputs {
        match input {
            FnArg::Typed(pat_ty) => {
                if let Pat::Ident(pi) = pat_ty.pat.as_ref() {
                    names.push(pi.ident.to_string());
                    types.push(pat_ty.ty.to_token_stream().to_string());
                } else {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some((names, types, ret_ty))
}

fn transform_crate_lib(
    crate_name: &str,
    lib_name: &str,
    source: &str,
    patch_arms: &mut Vec<String>,
    test_arms: &mut Vec<String>,
    patchable_fns: &mut BTreeSet<String>,
    registered_tests: &mut BTreeSet<String>,
) -> Result<String, String> {
    let file = syn::parse_file(source).map_err(|e| format!("parse {crate_name}: {e}"))?;
    let mut out = String::new();

    for attr in &file.attrs {
        // Strip `#![forbid(unsafe_code)]` / `#![deny(unsafe_code)]` in the shadow AST ONLY
        // (never the real crate) so injected atomic trampoline `transmute`s compile.
        let attr_str = attr.to_token_stream().to_string();
        if attr_str.contains("unsafe_code")
            && (attr_str.contains("forbid") || attr_str.contains("deny"))
        {
            continue;
        }
        out.push_str(&attr_str);
        out.push('\n');
    }

    let mut test_mod_idx = 0usize;

    for item in &file.items {
        match item {
            Item::Fn(item_fn) if check_fn_isolation_eligibility(item_fn).is_ok() => {
                let fn_slot_spec = if let Some((params, param_types, ret_ty)) = scalar_fn_sig(item_fn) {
                    Some((
                        params,
                        param_types.into_iter().map(str::to_string).collect::<Vec<_>>(),
                        ret_ty.to_string(),
                        "extern \"C\" fn",
                    ))
                } else if let Some((params, param_types, ret_ty)) = arbitrary_fn_sig(item_fn) {
                    Some((params, param_types, ret_ty, "fn"))
                } else {
                    None
                };
                if let Some((params, param_types, ret_ty, fn_abi)) = fn_slot_spec {
                    let fn_name = item_fn.sig.ident.to_string();
                    let slot_ident = format!("BRS_SLOT_{}__{}", lib_name, fn_name);
                    let qual_key = format!("{crate_name}::{fn_name}");
                    patchable_fns.insert(qual_key.clone());

                    let arg_types = param_types.join(", ");
                    let arg_names = params.join(", ");

                    out.push_str(&format!(
                        "pub static {slot_ident}: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);\n"
                    ));
                    for attr in &item_fn.attrs {
                        out.push_str(&attr.to_token_stream().to_string());
                        out.push('\n');
                    }
                    let vis_str = item_fn.vis.to_token_stream().to_string();
                    let sig_str = item_fn.sig.to_token_stream().to_string();
                    let body_stmts: String = item_fn
                        .block
                        .stmts
                        .iter()
                        .map(|s| s.to_token_stream().to_string())
                        .collect::<Vec<_>>()
                        .join("\n");

                    out.push_str(&format!(
                        "{vis_str} {sig_str} {{\n    let __brs_p = {slot_ident}.load(std::sync::atomic::Ordering::Acquire);\n    if __brs_p != 0 {{\n        let __brs_f: {fn_abi}({arg_types}) -> {ret_ty} = unsafe {{ std::mem::transmute(__brs_p) }};\n        return __brs_f({arg_names});\n    }}\n    {body_stmts}\n}}\n"
                    ));

                    patch_arms.push(format!(
                        "        \"{qual_key}\" => {{ {lib_name}::{slot_ident}.store(fn_ptr, Ordering::Release); 0 }}"
                    ));
                    continue;
                }
                out.push_str(&item.to_token_stream().to_string());
                out.push('\n');
            }
            Item::Mod(item_mod) if is_cfg_test_mod(item_mod) => {
                // Expose each #[cfg(test)] mod as a uniquely named pub mod __brs_tests_<idx>
                let mod_name = item_mod.ident.to_string();
                let brs_mod = format!("__brs_tests_{test_mod_idx}");
                test_mod_idx += 1;
                if let Some((_, sub_items)) = &item_mod.content {
                    out.push_str(&format!("pub mod {brs_mod} {{\n"));
                    for sub in sub_items {
                        if let Item::Fn(tf) = sub {
                            let is_test = tf.attrs.iter().any(|a| a.path().is_ident("test"));
                            if is_test {
                                let tname = tf.sig.ident.to_string();
                                let qual_test = format!("{crate_name}::{mod_name}::{tname}");
                                registered_tests.insert(qual_test.clone());
                                test_arms.push(format!(
                                    "            \"{qual_test}\" => {{ {lib_name}::{brs_mod}::{tname}(); }}"
                                ));
                                let sig_str = tf.sig.to_token_stream().to_string();
                                let blk_str = tf.block.to_token_stream().to_string();
                                out.push_str(&format!("    pub {sig_str} {blk_str}\n"));
                                continue;
                            }
                        }
                        out.push_str("    ");
                        out.push_str(&sub.to_token_stream().to_string());
                        out.push('\n');
                    }
                    out.push_str("}\n");
                }
            }
            other => {
                out.push_str(&other.to_token_stream().to_string());
                out.push('\n');
            }
        }
    }

    Ok(out)
}

fn is_cfg_test_mod(item_mod: &syn::ItemMod) -> bool {
    item_mod.attrs.iter().any(|a| {
        if !a.path().is_ident("cfg") {
            return false;
        }
        let s = a.meta.to_token_stream().to_string();
        s.contains("test")
    })
}

pub fn find_item_fn_in_file(path: &Path, target_fn_name: &str) -> Result<ItemFn, String> {
    let src = fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let file = syn::parse_file(&src).map_err(|e| format!("parse {}: {e}", path.display()))?;
    let bare = target_fn_name.rsplit("::").next().unwrap_or(target_fn_name);
    for item in file.items {
        if let Item::Fn(f) = item
            && f.sig.ident == bare {
                return Ok(f);
            }
    }
    Err(format!("fn {target_fn_name} not found in {}", path.display()))
}

/// Symlink non-member top-level workspace directories (e.g. `third_party/`) into the shadow
/// workspace root so `include_dir!("$CARGO_MANIFEST_DIR/../../...")` resolves cleanly.
fn symlink_root_assets(ws_root: &Path, shadow_root: &Path) {
    let Ok(entries) = fs::read_dir(ws_root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "target" | ".git" | ".brs" | "local" | "Cargo.toml" | "Cargo.lock"
        ) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let dst = shadow_root.join(&name);
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(entry.path(), &dst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_member_manifest_strips_non_lib_targets() {
        let raw = r#"[package]
name = "exec"
version = "0.1.0"
edition = "2021"

[[example]]
name = "digests"
path = "examples/digests.rs"

[[bench]]
name = "perf"

[[bin]]
name = "exec-cli"

[[test]]
name = "integration"

[dependencies]
label = { path = "../label" }
"#;
        let out = sanitize_member_manifest(raw);
        assert!(out.contains("autobins = false"));
        assert!(out.contains("autoexamples = false"));
        assert!(out.contains("autotests = false"));
        assert!(out.contains("autobenches = false"));
        assert!(!out.contains("[[example]]"));
        assert!(!out.contains("digests"));
        assert!(!out.contains("[[bench]]"));
        assert!(!out.contains("[[bin]]"));
        assert!(!out.contains("[[test]]"));
        assert!(out.contains("[dependencies]"));
        assert!(out.contains("label = { path = \"../label\" }"));
    }

    #[test]
    fn copy_src_assets_preserves_nested_json_files() {
        let base = std::env::temp_dir().join(format!("carnage_assets_{}", std::process::id()));
        let src = base.join("src");
        let dst = base.join("dst");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("flags.json"), "{}").unwrap();
        fs::write(src.join("nested/data.txt"), "hello").unwrap();
        fs::write(src.join("lib.rs"), "pub fn f() {}").unwrap();

        copy_src_assets(&src, &dst);

        assert!(dst.join("flags.json").exists());
        assert!(dst.join("nested/data.txt").exists());
        assert!(!dst.join("lib.rs").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn transform_instruments_u64_i32_bool_and_preserves_pub_vis() {
        let src = "pub fn is_valid(x: u64, y: i32) -> bool { x > 0 && y >= 0 }\n";
        let mut patch_arms = Vec::new();
        let mut test_arms = Vec::new();
        let mut patchable = BTreeSet::new();
        let mut tests = BTreeSet::new();
        let out = transform_crate_lib(
            "demo",
            "demo",
            src,
            &mut patch_arms,
            &mut test_arms,
            &mut patchable,
            &mut tests,
        )
        .unwrap();
        assert!(patchable.contains("demo::is_valid"));
        assert!(out.contains("pub fn is_valid"));
        assert!(out.contains("extern \"C\" fn(u64, i32) -> bool"));
        assert!(out.contains("Ordering::Acquire"));
        assert!(patch_arms[0].contains("Ordering::Release"));
    }

    #[test]
    fn transform_preserves_cfg_test_struct_fields_for_workspace_wrapper() {
        let src = r#"
pub struct Waits {
    #[cfg(test)]
    pub lane_locks: usize,
}
/// Symlink non-member top-level workspace directories (e.g. `third_party/`) into the shadow
/// workspace root so `include_dir!("$CARGO_MANIFEST_DIR/../../...")` resolves cleanly.
fn symlink_root_assets(ws_root: &Path, shadow_root: &Path) {
    let Ok(entries) = fs::read_dir(ws_root) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "target" | ".git" | ".brs" | "local" | "Cargo.toml" | "Cargo.lock"
        ) {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_dir() {
            continue;
        }
        let dst = shadow_root.join(&name);
        if dst.symlink_metadata().is_ok() {
            continue;
        }
        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(entry.path(), &dst);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_cfg_test_field() {
        let w = Waits { lane_locks: 1 };
        assert_eq!(w.lane_locks, 1);
    }
}
"#;
        let mut patch_arms = Vec::new();
        let mut test_arms = Vec::new();
        let mut patchable = BTreeSet::new();
        let mut tests = BTreeSet::new();
        let out = transform_crate_lib(
            "engine",
            "engine",
            src,
            &mut patch_arms,
            &mut test_arms,
            &mut patchable,
            &mut tests,
        )
        .unwrap();
        assert!(out.contains("lane_locks"));
        assert!(tests.contains("engine::tests::reads_cfg_test_field"));
    }

    #[test]
    fn symlink_root_assets_links_third_party_and_skips_excluded() {
        let base = std::env::temp_dir().join(format!(
            "carnage_symlink_assets_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let ws = base.join("ws");
        let shadow = base.join("shadow");
        fs::create_dir_all(ws.join("third_party/builtins_bzl")).unwrap();
        fs::write(ws.join("third_party/builtins_bzl/a.bzl"), "# bzl").unwrap();
        for excluded in ["target", ".git", ".brs", "local"] {
            fs::create_dir_all(ws.join(excluded)).unwrap();
        }
        fs::create_dir_all(ws.join("crates")).unwrap();
        fs::write(ws.join("Cargo.toml"), "[workspace]\n").unwrap();
        fs::write(ws.join("Cargo.lock"), "").unwrap();

        fs::create_dir_all(shadow.join("crates")).unwrap();
        fs::write(shadow.join("Cargo.toml"), "[workspace]\n").unwrap();

        symlink_root_assets(&ws, &shadow);

        assert!(shadow.join("third_party/builtins_bzl/a.bzl").exists());
        assert!(!shadow.join("target").exists());
        assert!(!shadow.join(".git").exists());
        assert!(!shadow.join(".brs").exists());
        assert!(!shadow.join("local").exists());
        assert!(!shadow.join("Cargo.lock").exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn sanitize_member_manifest_merges_non_cyclic_dev_deps_and_skips_cycles() {
        let raw = r#"[package]
name = "analysis"
version = "0.1.0"

[dependencies]
label = { path = "../label" }

[dev-dependencies]
modules = { path = "../modules" }
label = { path = "../label" }
cyclic_parent = { path = "../cyclic_parent" }
"#;
        let mut cyclic = BTreeSet::new();
        cyclic.insert("analysis".to_string());
        cyclic.insert("cyclic_parent".to_string());

        let out = sanitize_member_manifest_with_dev_deps(raw, &cyclic);
        assert!(out.contains("modules = { path = \"../modules\" }"));
        assert!(!out.contains("[dev-dependencies]"));
        assert!(!out.contains("cyclic_parent"));
        // `label` must not be duplicated
        assert_eq!(out.matches("label =").count(), 1);
    }

    #[test]
    fn transform_instruments_str_and_result_with_native_rust_fn_abi() {
        let src = "pub fn check_target_name(name: &str) -> Result<(), String> { if name.is_empty() { Err(\"empty\".into()) } else { Ok(()) } }\n";
        let mut patch_arms = Vec::new();
        let mut test_arms = Vec::new();
        let mut patchable = BTreeSet::new();
        let mut tests = BTreeSet::new();
        let out = transform_crate_lib(
            "label",
            "label",
            src,
            &mut patch_arms,
            &mut test_arms,
            &mut patchable,
            &mut tests,
        )
        .unwrap();
        assert!(patchable.contains("label::check_target_name"));
        assert!(out.contains("let __brs_f: fn(& str) -> Result < () , String >"));
        assert!(out.contains("Ordering::Acquire"));
    }

    #[test]
    fn transform_strips_forbid_unsafe_and_dedups_multiple_cfg_test_mods() {
        let src = r#"
#![forbid(unsafe_code)]
pub fn add(a: i64, b: i64) -> i64 { a + b }
#[cfg(test)]
mod tests_a {
    #[test]
    fn t1() {}
}
#[cfg(test)]
mod tests_b {
    #[test]
    fn t2() {}
}
"#;
        let mut patch_arms = Vec::new();
        let mut test_arms = Vec::new();
        let mut patchable = BTreeSet::new();
        let mut tests = BTreeSet::new();
        let out = transform_crate_lib(
            "label",
            "label",
            src,
            &mut patch_arms,
            &mut test_arms,
            &mut patchable,
            &mut tests,
        )
        .unwrap();
        assert!(!out.contains("forbid"));
        assert!(out.contains("pub mod __brs_tests_0"));
        assert!(out.contains("pub mod __brs_tests_1"));
        assert!(tests.contains("label::tests_a::t1"));
        assert!(tests.contains("label::tests_b::t2"));
    }
}
