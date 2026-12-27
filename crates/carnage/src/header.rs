use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use quote::ToTokens;
use syn::{ImplItem, Item};

use crate::gate::check_fn_isolation_eligibility;

/// Strip eligible concrete function bodies in a Rust source file to `{ loop {} }` and
/// normalize token formatting so any edit inside a concrete function body (including
/// adding/removing lines or comments) produces byte-for-byte identical stripped source.
///
/// Fails closed: if `syn::parse_file` fails (syntax error), returns `None` so the caller
/// passes the original file verbatim to `rustc`.
pub fn strip_concrete_bodies(src: &str) -> Option<String> {
    let mut file = syn::parse_file(src).ok()?;
    let stub_block: syn::Block = syn::parse_str("{ loop {} }").ok()?;

    file.items.retain(|item| !is_cfg_test_item(item));
    for item in &mut file.items {
        strip_item_bodies(item, &stub_block);
    }

    // Collect identifiers referenced in any remaining (unstripped) item bodies/signatures
    // so we can safely drop unreferenced private `fn` helpers (multiplying RBE early-cutoff
    // hit rate on commits that add or refactor private helpers without touching `pub` APIs).
    let kept_tokens: String = file
        .items
        .iter()
        .filter(|item| !is_droppable_private_fn(item))
        .map(|item| item.to_token_stream().to_string())
        .collect::<Vec<_>>()
        .join(" ");
    file.items.retain(|item| {
        if let Item::Fn(f) = item
            && is_droppable_private_fn(item)
        {
            let name = f.sig.ident.to_string();
            return kept_tokens.contains(&name);
        }
        true
    });

    Some(file.to_token_stream().to_string())
}

fn is_droppable_private_fn(item: &Item) -> bool {
    if let Item::Fn(f) = item {
        matches!(f.vis, syn::Visibility::Inherited)
            && check_fn_isolation_eligibility(f).is_ok()
            && !f.attrs.iter().any(|a| {
                a.path().is_ident("no_mangle")
                    || a.path().is_ident("export_name")
                    || a.path().is_ident("test")
            })
    } else {
        false
    }
}

fn is_cfg_test_item(item: &Item) -> bool {
    let attrs = match item {
        Item::Fn(x) => &x.attrs,
        Item::Mod(x) => &x.attrs,
        Item::Struct(x) => &x.attrs,
        Item::Enum(x) => &x.attrs,
        Item::Impl(x) => &x.attrs,
        Item::Use(x) => &x.attrs,
        Item::Const(x) => &x.attrs,
        Item::Static(x) => &x.attrs,
        Item::Type(x) => &x.attrs,
        _ => return false,
    };
    attrs.iter().any(|a| {
        a.path().is_ident("cfg")
            && matches!(&a.meta, syn::Meta::List(list) if list.tokens.to_string().trim() == "test")
    })
}

fn strip_item_bodies(item: &mut Item, stub_block: &syn::Block) {
    match item {
        Item::Fn(item_fn) => {
            if check_fn_isolation_eligibility(item_fn).is_ok() {
                *item_fn.block = stub_block.clone();
            }
        }
        Item::Impl(item_impl) => {
            // Only strip concrete non-generic inherent impl methods (never trait impls
            // or generic impl blocks where bodies can affect inference/monomorphization).
            if item_impl.trait_.is_none() && item_impl.generics.params.is_empty() {
                for impl_item in &mut item_impl.items {
                    if let ImplItem::Fn(m) = impl_item {
                        let is_eligible = m.sig.constness.is_none()
                            && m.sig.asyncness.is_none()
                            && m.sig.unsafety.is_none()
                            && m.sig.generics.params.is_empty()
                            && m.sig.generics.where_clause.is_none()
                            && !m.attrs.iter().any(|a| a.path().is_ident("inline"))
                            && !m.sig.output.to_token_stream().to_string().contains("impl ");
                        if is_eligible {
                            m.block = stub_block.clone();
                        }
                    }
                }
            }
        }
        Item::Mod(item_mod) => {
            if let Some((_, ref mut sub_items)) = item_mod.content {
                for sub in sub_items {
                    strip_item_bodies(sub, stub_block);
                }
            }
        }
        _ => {}
    }
}

/// Returns `true` only when a file contains a parent-relative path (`../` or `..\`)
/// inside `include_str!`, `include_bytes!`, `include!`, or `#[path = ...]`.
/// Ignores ordinary string literals like `name.starts_with("../")`.
fn has_parent_relative_ref(src: &str) -> bool {
    for needle in ["\"../", "\"..\\", "r#\"../"] {
        let mut start = 0;
        while let Some(rel) = src[start..].find(needle) {
            let pos = start + rel;
            let prefix = &src[pos.saturating_sub(40)..pos];
            if prefix.contains("include_str!")
                || prefix.contains("include_bytes!")
                || prefix.contains("include!")
                || prefix.contains("path")
            {
                return true;
            }
            start = pos + needle.len();
        }
    }
    false
}

fn copy_and_strip_tree(src_dir: &Path, dst_dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(src_dir).map_err(|e| format!("read {}: {e}", src_dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        let dst = dst_dir.join(entry.file_name());
        if path.is_dir() {
            fs::create_dir_all(&dst).map_err(|e| format!("mkdir {}: {e}", dst.display()))?;
            copy_and_strip_tree(&path, &dst)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            let raw = fs::read_to_string(&path)
                .map_err(|e| format!("read {}: {e}", path.display()))?;
            if has_parent_relative_ref(&raw) {
                return Err(format!("parent-relative path in {}", path.display()));
            }
            let out = strip_concrete_bodies(&raw).unwrap_or(raw);
            fs::write(&dst, out).map_err(|e| format!("write {}: {e}", dst.display()))?;
        } else {
            let _ = fs::copy(&path, &dst);
        }
    }
    Ok(())
}

/// Returns `true` when `rules_rust`'s `process_wrapper` args (before `--`) include
/// `--rustc-quit-on-rmeta true` (or `--rustc-quit-on-rmeta=true`), which is how
/// `rules_rust 0.75.0` (`rustc.bzl:1974`) signals a `RustcMetadata`-only action even
/// when `--emit=dep-info,metadata,link` is passed to `rustc`.
fn has_quit_on_rmeta(pw_args: &[String]) -> bool {
    let mut i = 0;
    while i < pw_args.len() {
        if pw_args[i] == "--rustc-quit-on-rmeta=true" {
            return true;
        }
        if pw_args[i] == "--rustc-quit-on-rmeta"
            && pw_args.get(i + 1).map(String::as_str) == Some("true")
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Returns `true` only when `rustc_args` requests `--emit=metadata` and does NOT emit `link`
/// (or `obj`/`asm`/`llvm-bc`/`llvm-ir`), ensuring full codegen/link actions never get stripped bodies.
fn is_metadata_only_emit(rustc_args: &[String]) -> bool {
    let mut has_metadata = false;
    let mut i = 0;
    while i < rustc_args.len() {
        let val = if let Some(v) = rustc_args[i].strip_prefix("--emit=") {
            Some(v)
        } else if rustc_args[i] == "--emit" {
            i += 1;
            rustc_args.get(i).map(String::as_str)
        } else {
            None
        };
        if let Some(emit_list) = val {
            for kind in emit_list.split(',') {
                let kind = kind.split('=').next().unwrap_or(kind).trim();
                match kind {
                    "metadata" => has_metadata = true,
                    "link" | "obj" | "asm" | "llvm-bc" | "llvm-ir" | "mir" => return false,
                    _ => {}
                }
            }
        }
        i += 1;
    }
    has_metadata
}

/// `carnage header -- <rustc> <rustc_args...>`
///
/// Hermetic Rust header compiler ("Bazel Turbine for Rust"):
/// Strips eligible concrete function bodies in a temporary shadow tree, invokes `rustc`
/// with `--remap-path-prefix` so embedded spans/paths match the original crate, and
/// emits a deterministic `.rmeta` whose SHA-256 digest is invariant under concrete
/// function-body edits.
pub fn run_header_wrapper(args: &[String]) -> ExitCode {
    if args.is_empty()
        || args[0] == "-h"
        || args[0] == "--help"
    {
        println!("usage: carnage header -- <rustc> <rustc_args...>");
        println!("Hermetic Rust header compiler: strips concrete fn bodies for deterministic .rmeta early cutoff.");
        return if args.is_empty() {
            ExitCode::from(2)
        } else {
            ExitCode::SUCCESS
        };
    }
    let rest = if args.first().map(String::as_str) == Some("--") {
        &args[1..]
    } else {
        args
    };
    if rest.is_empty() {
        eprintln!("usage: carnage header -- <rustc> <rustc_args...>");
        return ExitCode::from(2);
    }
    let rustc = &rest[0];
    let rustc_args = &rest[1..];

    // Support both direct `carnage header -- rustc <args...>` and `rules_rust`
    // `carnage header -- <process_wrapper> <pw_args...> -- <rustc> <rustc_args...>`.
    let dd_pos = rustc_args.iter().position(|a| a == "--");
    let pw_args = match dd_pos {
        Some(i) => &rustc_args[..i],
        None => &[],
    };
    let search_start = dd_pos.map(|i| i + 2).unwrap_or(0);

    // Only strip bodies on metadata-only actions:
    // (a) rules_rust `process_wrapper --rustc-quit-on-rmeta true -- ...`, OR
    // (b) direct `rustc --emit=metadata` (without `link`/codegen).
    let is_metadata_only =
        has_quit_on_rmeta(pw_args) || is_metadata_only_emit(&rustc_args[search_start..]);
    if !is_metadata_only {
        return exec_passthrough(rustc, rustc_args);
    }

    // Locate the crate root `.rs` argument (direct or inside a `@paramfile`).
    let rs_idx = rustc_args
        .iter()
        .enumerate()
        .skip(search_start)
        .find(|(_, a)| !a.starts_with('-') && a.ends_with(".rs"))
        .map(|(i, _)| i);
    let Some(rs_idx) = rs_idx else {
        // Check if `rules_rust` passed rustc args inside a `@paramfile`.
        if let Some((pf_idx, pf_arg)) = rustc_args
            .iter()
            .enumerate()
            .skip(search_start)
            .find(|(_, a)| a.starts_with('@'))
        {
            return run_header_with_paramfile(rustc, rustc_args, pf_idx, &pf_arg[1..]);
        }
        // Probe call (e.g. --version / --print): pass through unchanged.
        return exec_passthrough(rustc, rustc_args);
    };

    let orig_root = PathBuf::from(&rustc_args[rs_idx]);
    let Some(orig_dir) = orig_root.parent() else {
        return exec_passthrough(rustc, rustc_args);
    };
    let Some(file_name) = orig_root.file_name() else {
        return exec_passthrough(rustc, rustc_args);
    };

    // Build an isolated temp shadow directory for the stripped source tree.
    let shadow_dir = std::env::temp_dir().join(format!(
        "carnage_header_{}_{}",
        std::process::id(),
        blake3::hash(orig_root.to_string_lossy().as_bytes()).to_hex()
    ));
    let _ = fs::remove_dir_all(&shadow_dir);
    if fs::create_dir_all(&shadow_dir).is_err()
        || copy_and_strip_tree(orig_dir, &shadow_dir).is_err()
    {
        let _ = fs::remove_dir_all(&shadow_dir);
        return exec_passthrough(rustc, rustc_args);
    }

    let mut new_args = rustc_args.to_vec();
    new_args[rs_idx] = shadow_dir.join(file_name).to_string_lossy().into_owned();
    new_args.push("--cap-lints=allow".to_string());
    new_args.push(format!(
        "--remap-path-prefix={}={}",
        shadow_dir.display(),
        orig_dir.display()
    ));

    let code = exec_passthrough(rustc, &new_args);
    let _ = fs::remove_dir_all(&shadow_dir);
    code
}

fn run_header_with_paramfile(
    rustc: &str,
    rustc_args: &[String],
    pf_idx: usize,
    pf_path: &str,
) -> ExitCode {
    let Ok(raw_pf) = fs::read_to_string(pf_path) else {
        return exec_passthrough(rustc, rustc_args);
    };
    let mut lines: Vec<String> = raw_pf.lines().map(str::to_string).collect();
    let Some(rs_line_idx) = lines
        .iter()
        .position(|l| !l.starts_with('-') && l.ends_with(".rs"))
    else {
        return exec_passthrough(rustc, rustc_args);
    };
    let orig_root = PathBuf::from(&lines[rs_line_idx]);
    let (Some(orig_dir), Some(file_name)) = (orig_root.parent(), orig_root.file_name()) else {
        return exec_passthrough(rustc, rustc_args);
    };

    let shadow_dir = std::env::temp_dir().join(format!(
        "carnage_header_pf_{}_{}",
        std::process::id(),
        blake3::hash(orig_root.to_string_lossy().as_bytes()).to_hex()
    ));
    let _ = fs::remove_dir_all(&shadow_dir);
    if fs::create_dir_all(&shadow_dir).is_err()
        || copy_and_strip_tree(orig_dir, &shadow_dir).is_err()
    {
        let _ = fs::remove_dir_all(&shadow_dir);
        return exec_passthrough(rustc, rustc_args);
    }

    lines[rs_line_idx] = shadow_dir.join(file_name).to_string_lossy().into_owned();
    lines.push("--cap-lints=allow".to_string());
    lines.push(format!(
        "--remap-path-prefix={}={}",
        shadow_dir.display(),
        orig_dir.display()
    ));
    let shadow_pf = shadow_dir.join("__carnage_params");
    if fs::write(&shadow_pf, lines.join("\n") + "\n").is_err() {
        let _ = fs::remove_dir_all(&shadow_dir);
        return exec_passthrough(rustc, rustc_args);
    }

    let mut new_args = rustc_args.to_vec();
    new_args[pf_idx] = format!("@{}", shadow_pf.display());
    let code = exec_passthrough(rustc, &new_args);
    let _ = fs::remove_dir_all(&shadow_dir);
    code
}

fn exec_passthrough(rustc: &str, args: &[String]) -> ExitCode {
    match Command::new(rustc).args(args).status() {
        Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("carnage header failed to exec {rustc}: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve_rustc() -> String {
        let raw = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        if Path::new(&raw).exists() {
            return raw;
        }
        // Under Bazel test sandboxes, `$(RUSTC)` is an execpath (`bazel-out/.../external/<repo>/...`).
        if let Some((_, rest)) = raw.split_once("external/") {
            let candidate = PathBuf::from("..").join(rest);
            if candidate.exists() {
                return candidate.to_string_lossy().into_owned();
            }
        }
        raw
    }

    #[test]
    fn header_rmeta_sha256_is_identical_across_body_edits_and_changes_on_sig_edit() {
        let base = std::env::temp_dir().join(format!("carnage_turbine_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let out_dir = base.join("out");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let lib_rs = src_dir.join("lib.rs");
        let rmeta_v1 = out_dir.join("libdemo_v1.rmeta");
        let rmeta_v2 = out_dir.join("libdemo_v2.rmeta");
        let rmeta_v3 = out_dir.join("libdemo_v3.rmeta");

        let rustc = resolve_rustc();
        let emit = |out: &Path| {
            let args = vec![
                rustc.clone(),
                "--crate-name".to_string(),
                "demo".to_string(),
                "--edition".to_string(),
                "2021".to_string(),
                "--crate-type".to_string(),
                "lib".to_string(),
                "--emit=metadata".to_string(),
                "-o".to_string(),
                out.to_string_lossy().into_owned(),
                lib_rs.to_string_lossy().into_owned(),
            ];
            assert_eq!(run_header_wrapper(&args), ExitCode::SUCCESS);
            blake3::hash(&fs::read(out).unwrap()).to_hex().to_string()
        };

        // v1: initial implementation
        fs::write(
            &lib_rs,
            "pub struct Counter(u64);\nimpl Counter {\n    pub fn next(&self, x: u64) -> u64 { self.0 + x }\n}\npub fn add(a: i64, b: i64) -> i64 { a + b }\n",
        )
        .unwrap();
        let h1 = emit(&rmeta_v1);

        // v2: 10-line body edit + comments + brand new private helper fn + #[cfg(test)] module
        fs::write(
            &lib_rs,
            "pub struct Counter(u64);\nimpl Counter {\n    pub fn next(&self, x: u64) -> u64 {\n        // multi-line body change\n        let tmp = self.0.wrapping_add(x);\n        helper(tmp)\n    }\n}\nfn helper(v: u64) -> u64 { v.wrapping_mul(3) ^ 0xdeadbeef }\npub fn add(a: i64, b: i64) -> i64 {\n    let s = a.saturating_add(b);\n    s.saturating_add(42)\n}\n#[cfg(test)]\nmod tests {\n    use super::*;\n    #[test]\n    fn checks_add() { assert_eq!(add(1, 2), 3); }\n}\n",
        )
        .unwrap();
        let h2 = emit(&rmeta_v2);

        // v3: signature edit (i64 -> u64)
        fs::write(
            &lib_rs,
            "pub struct Counter(u64);\nimpl Counter {\n    pub fn next(&self, x: u64) -> u64 { self.0 + x }\n}\npub fn add(a: u64, b: u64) -> u64 { a + b }\n",
        )
        .unwrap();
        let h3 = emit(&rmeta_v3);

        assert_eq!(h1, h2, "concrete body edit must produce IDENTICAL .rmeta digest (Bazel/RBE early cutoff!)");
        assert_ne!(h1, h3, "signature edit must change .rmeta digest");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn header_supports_rules_rust_process_wrapper_double_dash_forwarding() {
        let base = std::env::temp_dir().join(format!(
            "carnage_turbine_pw_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let out_dir = base.join("out");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let lib_rs = src_dir.join("lib.rs");
        fs::write(&lib_rs, "pub fn one_line(x: usize) -> usize { x + 180 }\n").unwrap();
        let rmeta = out_dir.join("libpw.rmeta");

        // Simulate `rules_rust` process_wrapper invocation using `/usr/bin/env -- <rustc> ...`
        let rustc = resolve_rustc();
        let args = vec![
            "--".to_string(),
            "/usr/bin/env".to_string(),
            "--".to_string(),
            rustc,
            "--crate-name".to_string(),
            "pw_demo".to_string(),
            "--edition".to_string(),
            "2021".to_string(),
            "--crate-type".to_string(),
            "lib".to_string(),
            "--emit=metadata".to_string(),
            "-o".to_string(),
            rmeta.to_string_lossy().into_owned(),
            lib_rs.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_header_wrapper(&args), ExitCode::SUCCESS);
        assert!(rmeta.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn header_passes_through_when_emitting_link() {
        assert!(is_metadata_only_emit(&[
            "--emit=metadata".to_string(),
        ]));
        assert!(is_metadata_only_emit(&[
            "--emit=dep-info,metadata".to_string(),
        ]));
        assert!(!is_metadata_only_emit(&[
            "--emit=dep-info,metadata,link".to_string(),
        ]));
        assert!(!is_metadata_only_emit(&["--emit=link".to_string()]));
        assert!(!is_metadata_only_emit(&[]));
    }

    #[test]
    fn header_allows_rules_rust_quit_on_rmeta_with_emit_link() {
        let pw_args = vec![
            "--rustc-quit-on-rmeta".to_string(),
            "true".to_string(),
        ];
        assert!(has_quit_on_rmeta(&pw_args));
        assert!(has_quit_on_rmeta(&[
            "--rustc-quit-on-rmeta=true".to_string()
        ]));
        assert!(!has_quit_on_rmeta(&[
            "--rustc-quit-on-rmeta".to_string(),
            "false".to_string(),
        ]));

        // End-to-end: simulate `process_wrapper --rustc-quit-on-rmeta true -- rustc --emit=dep-info,metadata,link`
        // via a tiny shell shim that skips `--rustc-quit-on-rmeta true --` and runs rustc --emit=metadata.
        let base = std::env::temp_dir().join(format!(
            "carnage_turbine_quit_rmeta_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let out_dir = base.join("out");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let lib_rs = src_dir.join("lib.rs");
        fs::write(&lib_rs, "pub fn answer(x: u64) -> u64 { x + 42 }\n").unwrap();
        let rmeta = out_dir.join("libqrm.rmeta");
        let rustc = resolve_rustc();

        let args = vec![
            "--".to_string(),
            "/bin/sh".to_string(),
            "-c".to_string(),
            "shift 2; exec \"$@\"".to_string(),
            "--rustc-quit-on-rmeta".to_string(),
            "true".to_string(),
            "--".to_string(),
            rustc,
            "--crate-name".to_string(),
            "qrm".to_string(),
            "--edition".to_string(),
            "2021".to_string(),
            "--crate-type".to_string(),
            "lib".to_string(),
            "--emit=dep-info,metadata,link".to_string(),
            "--out-dir".to_string(),
            out_dir.to_string_lossy().into_owned(),
            lib_rs.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_header_wrapper(&args), ExitCode::SUCCESS);
        assert!(rmeta.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn header_falls_back_cleanly_on_parent_relative_include_str() {
        let base = std::env::temp_dir().join(format!(
            "carnage_turbine_parent_inc_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let out_dir = base.join("out");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        fs::write(base.join("data.txt"), "hello-starlift").unwrap();
        let lib_rs = src_dir.join("lib.rs");
        fs::write(
            &lib_rs,
            "pub const DATA: &str = include_str!(\"../data.txt\");\npub fn len() -> usize { DATA.len() }\n",
        )
        .unwrap();
        let rmeta = out_dir.join("libparent_inc.rmeta");
        let rustc = resolve_rustc();

        let args = vec![
            rustc,
            "--crate-name".to_string(),
            "parent_inc".to_string(),
            "--edition".to_string(),
            "2021".to_string(),
            "--crate-type".to_string(),
            "lib".to_string(),
            "--emit=metadata".to_string(),
            "-o".to_string(),
            rmeta.to_string_lossy().into_owned(),
            lib_rs.to_string_lossy().into_owned(),
        ];
        assert_eq!(run_header_wrapper(&args), ExitCode::SUCCESS);
        assert!(rmeta.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn header_handles_rules_rust_quit_on_rmeta_with_paramfile() {
        let base = std::env::temp_dir().join(format!(
            "carnage_turbine_paramfile_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let out_dir = base.join("out");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&out_dir).unwrap();

        let lib_rs = src_dir.join("lib.rs");
        let params_path = base.join("rustc.params");
        let rmeta_v1 = out_dir.join("libpf_v1.rmeta");
        let rmeta_v2 = out_dir.join("libpf_v2.rmeta");
        let rustc = resolve_rustc();

        let run_once = |rmeta_out: &Path| {
            let params_content = format!(
                "--crate-name\npf_demo\n--edition\n2021\n--crate-type\nlib\n--emit=metadata\n-o\n{}\n{}\n",
                rmeta_out.display(),
                lib_rs.display()
            );
            fs::write(&params_path, params_content).unwrap();
            let args = vec![
                "--".to_string(),
                "/bin/sh".to_string(),
                "-c".to_string(),
                "shift 2; exec \"$@\"".to_string(),
                "--rustc-quit-on-rmeta".to_string(),
                "true".to_string(),
                "--".to_string(),
                rustc.clone(),
                format!("@{}", params_path.display()),
            ];
            assert_eq!(run_header_wrapper(&args), ExitCode::SUCCESS);
            blake3::hash(&fs::read(rmeta_out).unwrap()).to_hex().to_string()
        };

        fs::write(&lib_rs, "pub fn calc(x: u64) -> u64 { x + 1 }\n").unwrap();
        let h1 = run_once(&rmeta_v1);

        fs::write(
            &lib_rs,
            "pub fn calc(x: u64) -> u64 {\n    // body edit inside @paramfile\n    x.wrapping_add(99)\n}\n",
        )
        .unwrap();
        let h2 = run_once(&rmeta_v2);

        assert_eq!(h1, h2, "@paramfile concrete body edit must produce identical .rmeta SHA-256");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cfg_test_stripping_only_matches_exact_cfg_test() {
        let src = r#"
#[cfg(test)]
mod unit_tests {
    fn helper() {}
}
#[cfg(not(test))]
pub fn prod_only() -> usize { 1 }
#[cfg(any(test, feature = "x"))]
pub fn any_test_or_x() -> usize { 2 }
#[cfg(feature = "testing")]
pub fn feature_testing() -> usize { 3 }
"#;
        let stripped = strip_concrete_bodies(src).expect("valid rust");
        assert!(!stripped.contains("unit_tests"), "exact #[cfg(test)] must be stripped");
        assert!(stripped.contains("prod_only"), "#[cfg(not(test))] must be preserved");
        assert!(stripped.contains("any_test_or_x"), "#[cfg(any(test, ...))] must be preserved");
        assert!(stripped.contains("feature_testing"), "#[cfg(feature = \"testing\")] must be preserved");
    }

    #[test]
    fn parent_relative_check_ignores_ordinary_string_literals() {
        let normal = r#"pub fn check_target_name(name: &str) -> bool { !name.starts_with("../") }"#;
        assert!(!has_parent_relative_ref(normal));

        let inc = r#"pub const X: &str = include_str!("../data.txt");"#;
        assert!(has_parent_relative_ref(inc));

        let mod_path = r#"#[path = "../shared.rs"] mod shared;"#;
        assert!(has_parent_relative_ref(mod_path));
    }
}
