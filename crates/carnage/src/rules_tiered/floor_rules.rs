//! Floor-proven `fast`/`hot` AST detectors extracted from Apple Silicon and
//! `spacetime` profiling (Claims 03, 07, 25, 28, 29), plus per-rule toggle
//! matching (`enable` / `disable`) for workspace and per-crate overrides.

use std::collections::BTreeSet;

use syn::{BinOp, Expr, ExprBinary, ExprLit, ExprMethodCall, ExprPath, Lit, Type, TypeArray};

use super::{CrateMeta, WorkspaceTiers, path_tail};

pub(super) fn is_push_from_le_bytes(node: &ExprMethodCall) -> bool {
    if node.method != "push" || node.args.len() != 1 {
        return false;
    }
    let Expr::Call(call) = &node.args[0] else {
        return false;
    };
    let Expr::Path(ExprPath { path, .. }) = call.func.as_ref() else {
        return false;
    };
    matches!(
        path_tail(path).as_str(),
        "u16::from_le_bytes"
            | "u16::from_be_bytes"
            | "u32::from_le_bytes"
            | "u32::from_be_bytes"
            | "u64::from_le_bytes"
            | "u64::from_be_bytes"
            | "i16::from_le_bytes"
            | "i32::from_le_bytes"
            | "f32::from_le_bytes"
    )
}

pub(super) fn is_chars_unwrap(node: &ExprMethodCall) -> bool {
    if !matches!(node.method.to_string().as_str(), "unwrap" | "expect") {
        return false;
    }
    let Expr::MethodCall(next_call) = node.receiver.as_ref() else {
        return false;
    };
    if next_call.method != "next" {
        return false;
    }
    let Expr::MethodCall(chars_call) = next_call.receiver.as_ref() else {
        return false;
    };
    chars_call.method == "chars"
}

pub(super) fn is_unaligned_atomic_array(node: &TypeArray) -> bool {
    let Type::Path(tp) = node.elem.as_ref() else {
        return false;
    };
    let is_atomic = tp.path.segments.last().is_some_and(|s| {
        matches!(
            s.ident.to_string().as_str(),
            "AtomicUsize"
                | "AtomicIsize"
                | "AtomicU64"
                | "AtomicI64"
                | "AtomicU32"
                | "AtomicI32"
                | "AtomicU16"
                | "AtomicU8"
                | "AtomicBool"
        )
    });
    if !is_atomic {
        return false;
    }
    !matches!(
        &node.len,
        Expr::Lit(ExprLit {
            lit: Lit::Int(i),
            ..
        }) if i.base10_digits() == "1"
    )
}

pub(super) fn is_runtime_div_or_rem(node: &ExprBinary) -> bool {
    matches!(node.op, BinOp::Div(_) | BinOp::Rem(_))
        && !matches!(node.right.as_ref(), Expr::Lit(_))
}

/// Returns true if a toggle string (`"div_in_nested_loop"`, `"hot::div_in_nested_loop"`,
/// `"core::long_fn"`, `"mq::carnage_gate"`, `"monolith"`) matches a ratchet key
/// (`"hot src/lib.rs::f::div_in_nested_loop"`, `"build_config mq::carnage_gate"`, etc.).
pub fn rule_matches_key(toggle: &str, key: &str) -> bool {
    let Some((kind, rest)) = key.split_once(' ') else {
        return toggle == key;
    };
    if toggle == kind || toggle == rest {
        return true;
    }
    let tail = rest.rsplit("::").next().unwrap_or(rest);
    if toggle == tail {
        return true;
    }
    if let Some((t_kind, t_rule)) = toggle.split_once("::") {
        if t_kind == kind && t_rule == tail {
            return true;
        }
        if t_kind == "fast" && kind == "hot" && t_rule == tail {
            return true;
        }
        // Handle rules whose own name contains `::` (e.g. `hw::unbuffered_io_in_loop`).
        if rest.ends_with(&format!("::{toggle}")) {
            return true;
        }
    }
    false
}

/// Returns true if a toggle string matches a `HotFinding::rule` (`"div_in_nested_loop"`
/// or `"hot::div_in_nested_loop"` or `"fast::div_in_nested_loop"`).
pub fn rule_matches_hot(toggle: &str, rule: &str) -> bool {
    if toggle == rule || toggle == "hot" {
        return true;
    }
    toggle
        .strip_prefix("hot::")
        .or_else(|| toggle.strip_prefix("fast::"))
        == Some(rule)
}

const HOT_RULES: &[&str] = &[
    "unaligned_atomic_array",
    "push_from_le_bytes",
    "chars_unwrap_in_loop",
    "div_in_nested_loop",
    "jagged_vec",
    "large_enum_variant",
    "arc_clone_in_loop",
    "vendor_simd",
    "alloc_in_loop",
    "clock_in_loop",
    "index_in_hot_loop",
    "work_under_lock",
    "unpadded_shared_atomic",
    "hw::unbuffered_io_in_loop",
];

const SAFE_RULES: &[&str] = &[
    "long_fn",
    "lock_unwrap",
    "test_sleep",
    "detached_spawn",
    "escape",
    "sans_io_strict",
    "unbounded_channel",
];

const LIVE_RULES: &[&str] = &[
    "sleep_in_loop",
    "work_under_lock",
    "await_under_lock",
    "untrusted_capacity",
    "high_cardinality_label",
    "unbounded_channel",
];

const VERIFY_RULES: &[&str] = &[
    "nondet_clock",
    "nondet_rng",
    "nondet_hash_iter",
    "ignored_proof",
    "missing_property_or_model_test",
];

fn toggle_name(t: &str) -> (&str, &str) {
    if let Some((p, r)) = t.split_once("::") {
        (p, r)
    } else {
        ("", t)
    }
}

/// Effective per-crate rule toggles combining `[workspace.metadata.carnage]`
/// and `[package.metadata.carnage]` (`enable` / `disable`).
#[derive(Debug, Clone, Default)]
pub struct EffectiveToggles {
    pub enable: BTreeSet<String>,
    pub disable: BTreeSet<String>,
}

impl EffectiveToggles {
    pub fn for_crate(ws: &WorkspaceTiers, crate_meta: &CrateMeta) -> Self {
        let mut enable = ws.enable.clone();
        enable.extend(crate_meta.enable.iter().cloned());
        let mut disable: BTreeSet<String> = ws
            .disable
            .iter()
            .filter(|r| !crate_meta.enable.contains(*r))
            .cloned()
            .collect();
        disable.extend(crate_meta.disable.iter().cloned());
        Self { enable, disable }
    }

    pub fn is_empty(&self) -> bool {
        self.enable.is_empty() && self.disable.is_empty()
    }

    pub fn activates_hot(&self) -> bool {
        self.enable.iter().any(|t| {
            let (p, r) = toggle_name(t);
            matches!(p, "" | "hot" | "fast") && (HOT_RULES.contains(&r) || HOT_RULES.contains(&t.as_str()))
        })
    }

    pub fn activates_safe(&self) -> bool {
        self.enable.iter().any(|t| {
            let (p, r) = toggle_name(t);
            matches!(p, "" | "safe" | "core") && SAFE_RULES.contains(&r)
        })
    }

    pub fn activates_live(&self) -> bool {
        self.enable.iter().any(|t| {
            let (p, r) = toggle_name(t);
            matches!(p, "" | "live" | "promises") && LIVE_RULES.contains(&r)
        })
    }

    pub fn activates_verify(&self) -> bool {
        self.enable.iter().any(|t| {
            let (p, r) = toggle_name(t);
            matches!(p, "" | "verify" | "proven") && VERIFY_RULES.contains(&r)
        })
    }

    pub fn is_disabled_key(&self, key: &str) -> bool {
        self.disable.iter().any(|t| rule_matches_key(t, key))
    }

    pub fn is_enabled_key(&self, key: &str) -> bool {
        self.enable.iter().any(|t| rule_matches_key(t, key))
    }

    pub fn keep_hot_rule(&self, rule: &str, pack_hot: bool) -> bool {
        let disabled = self.disable.iter().any(|t| rule_matches_hot(t, rule));
        if disabled {
            return false;
        }
        pack_hot || self.enable.iter().any(|t| rule_matches_hot(t, rule))
    }

    pub fn keep_tiered_key(
        &self,
        key: &str,
        pack_safe: bool,
        pack_tcb: bool,
        pack_live: bool,
        pack_verify: bool,
    ) -> bool {
        if self.is_disabled_key(key) {
            return false;
        }
        let kind = key.split_once(' ').map_or(key, |(k, _)| k);
        let from_pack = match kind {
            "tcb" => pack_safe || pack_tcb,
            "core" | "sans_io_strict" | "escape" | "lock_unwrap" | "test_sleep"
            | "detached_spawn" => pack_safe,
            "live" | "unbounded_channel" | "promises" => {
                pack_live || (kind == "unbounded_channel" && pack_safe)
            }
            "verify" | "proven" => pack_verify,
            _ => true,
        };
        from_pack || self.is_enabled_key(key)
    }
}
