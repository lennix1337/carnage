use std::collections::BTreeMap;
use quote::ToTokens;
use serde::{Deserialize, Serialize};
use syn::visit::Visit;
use syn::{Attribute, Block, File, Item, ItemFn, ReturnType, Signature, Type, Visibility};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileFingerprint {
    /// BLAKE3 hash of all crate/module interface surfaces (everything outside isolated private fn bodies).
    pub interface_hash: String,
    /// Map from qualified function name -> BLAKE3 hash of its body tokens.
    pub private_bodies: BTreeMap<String, String>,
    /// Map from qualified function name -> canonical signature string (for diagnostics / codegen).
    pub private_sigs: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GateDecision {
    NoChange,
    BodyOnly {
        changed_fns: Vec<String>,
    },
    Fallback {
        reason: String,
    },
}

/// Checks whether a `syn::Type` contains any `impl Trait` (RPIT / APIT) anywhere.
struct ImplTraitFinder {
    found: bool,
}

impl<'ast> Visit<'ast> for ImplTraitFinder {
    fn visit_type_impl_trait(&mut self, _node: &'ast syn::TypeImplTrait) {
        self.found = true;
    }
}

fn has_impl_trait_in_sig(sig: &Signature) -> bool {
    let mut finder = ImplTraitFinder { found: false };
    finder.visit_signature(sig);
    finder.found
}

/// Checks whether a function body contains nested items that could leak to metadata/exports
/// (e.g., `pub` items, `macro_rules!`, `#[no_mangle]`, `#[export_name]`).
struct BodyLeakFinder {
    reason: Option<&'static str>,
}

impl<'ast> Visit<'ast> for BodyLeakFinder {
    fn visit_item(&mut self, item: &'ast Item) {
        if self.reason.is_some() {
            return;
        }
        match item {
            Item::Macro(_) => {
                self.reason = Some("nested macro inside body");
                return;
            }
            Item::Static(_) => {
                self.reason = Some("nested static inside body");
                return;
            }
            Item::Const(c) if !matches!(c.vis, Visibility::Inherited) => {
                self.reason = Some("nested pub const inside body");
                return;
            }
            Item::ForeignMod(_) => {
                self.reason = Some("nested extern block inside body");
                return;
            }
            Item::Type(_) => {
                self.reason = Some("nested type alias inside body");
                return;
            }
            Item::Fn(f) => {
                if !matches!(f.vis, Visibility::Inherited) {
                    self.reason = Some("nested pub fn inside body");
                    return;
                }
                if has_export_or_inline_attr(&f.attrs) {
                    self.reason = Some("nested export/inline attr inside body");
                    return;
                }
            }
            Item::Struct(s) if !matches!(s.vis, Visibility::Inherited) => {
                self.reason = Some("nested pub struct inside body");
                return;
            }
            Item::Enum(e) if !matches!(e.vis, Visibility::Inherited) => {
                self.reason = Some("nested pub enum inside body");
                return;
            }
            Item::Trait(t) if !matches!(t.vis, Visibility::Inherited) => {
                self.reason = Some("nested pub trait inside body");
                return;
            }
            Item::Union(u) if !matches!(u.vis, Visibility::Inherited) => {
                self.reason = Some("nested pub union inside body");
                return;
            }
            Item::Mod(m) if m.content.is_none() => {
                self.reason = Some("out-of-line mod inside body");
                return;
            }
            Item::Impl(_) => {
                // Local impls of foreign traits can affect coherence!
                self.reason = Some("nested impl inside body");
                return;
            }
            _ => {}
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.reason.is_some() {
            return;
        }
        // Fail closed on body macros that can pull external assets (`include_str!`) or expand items.
        let ident = mac.path.segments.last().map(|s| s.ident.to_string());
        if matches!(
            ident.as_deref(),
            Some("include" | "include_str" | "include_bytes" | "macro_rules")
        ) {
            self.reason = Some("asset or item-generating macro inside body");
            return;
        }
        syn::visit::visit_macro(self, mac);
    }
}

fn has_export_or_inline_attr(attrs: &[Attribute]) -> bool {
    for attr in attrs {
        let path = attr.path();
        if path.is_ident("doc") || path.is_ident("allow") {
            continue;
        }
        if path.is_ident("inline") {
            // Only `#[inline(never)]` is safe for body isolation; `#[inline]` or `#[inline(always)]` leaks!
            let tokens = attr.meta.to_token_stream().to_string();
            let compact: String = tokens.chars().filter(|c| !c.is_whitespace()).collect();
            if compact == "inline(never)" {
                continue;
            }
            return true;
        }
        // Any other attribute (`#[no_mangle]`, `#[export_name]`, `#[cfg]`, `#[test]`, proc macros) -> fail closed.
        return true;
    }
    false
}

/// Returns `Ok(())` if a function/method signature + attrs + body is strictly eligible
/// for body-only isolation, or `Err(reason)` if edits must invalidate the interface hash.
pub fn check_sig_and_body_eligibility(
    _vis: &Visibility,
    attrs: &[Attribute],
    sig: &Signature,
    block: &Block,
) -> Result<(), &'static str> {
    if sig.constness.is_some() {
        return Err("const fn");
    }
    if sig.asyncness.is_some() {
        return Err("async fn");
    }
    if sig.unsafety.is_some() {
        return Err("unsafe fn");
    }
    if sig.abi.is_some() {
        return Err("non-Rust ABI");
    }
    if !sig.generics.params.is_empty() || sig.generics.where_clause.is_some() {
        return Err("generic fn");
    }
    if has_impl_trait_in_sig(sig) {
        return Err("impl Trait / RPIT in signature");
    }
    if let ReturnType::Type(_, ty) = &sig.output {
        if matches!(ty.as_ref(), Type::Infer(_)) {
            return Err("inferred return type");
        }
    }
    if has_export_or_inline_attr(attrs) {
        return Err("disallowed attribute on fn");
    }
    let mut leak = BodyLeakFinder { reason: None };
    leak.visit_block(block);
    if let Some(r) = leak.reason {
        return Err(r);
    }
    Ok(())
}

pub fn check_fn_isolation_eligibility(item_fn: &ItemFn) -> Result<(), &'static str> {
    check_sig_and_body_eligibility(&item_fn.vis, &item_fn.attrs, &item_fn.sig, &item_fn.block)
}

fn hash_bytes(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

fn hash_block(block: &Block) -> String {
    let s = block.to_token_stream().to_string();
    hash_bytes(s.as_bytes())
}

/// Computes a deterministic `FileFingerprint` for Rust source code.
/// Fails closed (returns `Err`) if the file does not parse as valid Rust.
pub fn fingerprint_source(source: &str) -> Result<FileFingerprint, String> {
    let file: File = syn::parse_file(source).map_err(|e| format!("parse error: {e}"))?;

    let mut iface_hasher = blake3::Hasher::new();
    let mut private_bodies = BTreeMap::new();
    let mut private_sigs = BTreeMap::new();

    // Hash crate-level inner attributes (#![...])
    for attr in &file.attrs {
        iface_hasher.update(b"CRATE_ATTR:");
        iface_hasher.update(attr.to_token_stream().to_string().as_bytes());
        iface_hasher.update(b"\n");
    }

    hash_items(
        &file.items,
        "",
        &mut iface_hasher,
        &mut private_bodies,
        &mut private_sigs,
    );

    Ok(FileFingerprint {
        interface_hash: iface_hasher.finalize().to_hex().to_string(),
        private_bodies,
        private_sigs,
    })
}

fn hash_items(
    items: &[Item],
    mod_prefix: &str,
    iface_hasher: &mut blake3::Hasher,
    private_bodies: &mut BTreeMap<String, String>,
    private_sigs: &mut BTreeMap<String, String>,
) {
    for item in items {
        match item {
            Item::Fn(item_fn) if check_fn_isolation_eligibility(item_fn).is_ok() => {
                let qual_name = if mod_prefix.is_empty() {
                    item_fn.sig.ident.to_string()
                } else {
                    format!("{mod_prefix}::{}", item_fn.sig.ident)
                };
                // Hash the attributes, visibility, and signature into the interface surface,
                // EXCLUDING the body block so isolated body edits keep interface_hash identical.
                iface_hasher.update(b"ISOLATED_FN:");
                for attr in &item_fn.attrs {
                    iface_hasher.update(attr.to_token_stream().to_string().as_bytes());
                }
                iface_hasher.update(item_fn.vis.to_token_stream().to_string().as_bytes());
                iface_hasher.update(b" ");
                let sig_str = item_fn.sig.to_token_stream().to_string();
                iface_hasher.update(sig_str.as_bytes());
                iface_hasher.update(b"\n");

                let body_h = hash_block(&item_fn.block);
                private_bodies.insert(qual_name.clone(), body_h);
                private_sigs.insert(qual_name, sig_str);
            }
            Item::Mod(item_mod) => {
                // Only recurse into non-#[cfg(test)] inline private modules if no cfg attrs;
                // otherwise hash the entire module into interface_hash (fail-closed!).
                let is_plain_private_inline = matches!(item_mod.vis, Visibility::Inherited)
                    && item_mod.attrs.is_empty()
                    && item_mod.content.is_some();
                if is_plain_private_inline {
                    iface_hasher.update(b"INLINE_MOD:");
                    iface_hasher.update(item_mod.ident.to_string().as_bytes());
                    iface_hasher.update(b"{\n");
                    let next_prefix = if mod_prefix.is_empty() {
                        item_mod.ident.to_string()
                    } else {
                        format!("{mod_prefix}::{}", item_mod.ident)
                    };
                    if let Some((_, sub_items)) = &item_mod.content {
                        hash_items(
                            sub_items,
                            &next_prefix,
                            iface_hasher,
                            private_bodies,
                            private_sigs,
                        );
                    }
                    iface_hasher.update(b"}\n");
                } else {
                    iface_hasher.update(b"OPAQUE_MOD:");
                    iface_hasher.update(item_mod.to_token_stream().to_string().as_bytes());
                    iface_hasher.update(b"\n");
                }
            }
            Item::Impl(item_impl)
                if item_impl.trait_.is_none()
                    && item_impl.attrs.is_empty()
                    && item_impl.generics.params.is_empty()
                    && item_impl.generics.where_clause.is_none() =>
            {
                let self_ty_str = item_impl.self_ty.to_token_stream().to_string();
                iface_hasher.update(b"INHERENT_IMPL:");
                iface_hasher.update(self_ty_str.as_bytes());
                iface_hasher.update(b"{\n");
                for ii in &item_impl.items {
                    match ii {
                        syn::ImplItem::Fn(m)
                            if check_sig_and_body_eligibility(
                                &m.vis, &m.attrs, &m.sig, &m.block,
                            )
                            .is_ok() =>
                        {
                            let qual_name = if mod_prefix.is_empty() {
                                format!("{self_ty_str}::{}", m.sig.ident)
                            } else {
                                format!("{mod_prefix}::{self_ty_str}::{}", m.sig.ident)
                            };
                            iface_hasher.update(b"ISOLATED_METHOD:");
                            for attr in &m.attrs {
                                iface_hasher.update(attr.to_token_stream().to_string().as_bytes());
                            }
                            iface_hasher.update(m.vis.to_token_stream().to_string().as_bytes());
                            iface_hasher.update(b" ");
                            let sig_str = m.sig.to_token_stream().to_string();
                            iface_hasher.update(sig_str.as_bytes());
                            iface_hasher.update(b"\n");

                            let body_h = hash_block(&m.block);
                            private_bodies.insert(qual_name.clone(), body_h);
                            private_sigs.insert(qual_name, sig_str);
                        }
                        other => {
                            iface_hasher.update(b"IMPL_ITEM:");
                            iface_hasher.update(other.to_token_stream().to_string().as_bytes());
                            iface_hasher.update(b"\n");
                        }
                    }
                }
                iface_hasher.update(b"}\n");
            }
            other => {
                // Every pub fn, const fn, async fn, RPIT fn, generic fn, struct, enum, trait,
                // impl, macro, use, const, static, etc. goes verbatim into interface_hash.
                iface_hasher.update(b"ITEM:");
                iface_hasher.update(other.to_token_stream().to_string().as_bytes());
                iface_hasher.update(b"\n");
            }
        }
    }
}

/// Compare previous and current fingerprints to decide whether body-only fast path is sound.
pub fn evaluate_gate(prev: &FileFingerprint, curr: &FileFingerprint) -> GateDecision {
    if prev.interface_hash != curr.interface_hash {
        return GateDecision::Fallback {
            reason: "interface hash changed (signature, pub item, RPIT, const, generic, macro, or module edit)".into(),
        };
    }
    if prev.private_bodies.len() != curr.private_bodies.len() {
        return GateDecision::Fallback {
            reason: "set of private functions changed".into(),
        };
    }
    let mut changed = Vec::new();
    for (name, new_hash) in &curr.private_bodies {
        match prev.private_bodies.get(name) {
            Some(old_hash) if old_hash == new_hash => {}
            Some(_) => changed.push(name.clone()),
            None => {
                return GateDecision::Fallback {
                    reason: format!("new private function added: {name}"),
                };
            }
        }
    }
    if changed.is_empty() {
        GateDecision::NoChange
    } else {
        GateDecision::BodyOnly {
            changed_fns: changed,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE_SRC: &str = r#"
pub fn compute(x: i64, y: i64) -> i64 {
    compute_inner(x, y)
}

#[inline(never)]
fn compute_inner(x: i64, y: i64) -> i64 {
    x + y + 1
}

pub fn iter_vals(xs: &[i64]) -> impl Iterator<Item = i64> + '_ {
    xs.iter().copied()
}

pub const fn magic() -> u32 {
    1
}

fn generic_helper<T>(v: T) -> T {
    v
}

#[inline]
fn inlined_helper(x: i64) -> i64 {
    x * 2
}

macro_rules! mk {
    ($x:expr) => { $x + 1 };
}
"#;

    #[test]
    fn private_body_edit_is_body_only() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("x + y + 1", "x + y + 2");
        let curr = fingerprint_source(&edited).unwrap();
        assert_eq!(
            evaluate_gate(&prev, &curr),
            GateDecision::BodyOnly {
                changed_fns: vec!["compute_inner".into()]
            }
        );
    }

    #[test]
    fn no_edit_is_no_change() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let curr = fingerprint_source(BASE_SRC).unwrap();
        assert_eq!(evaluate_gate(&prev, &curr), GateDecision::NoChange);
    }

    #[test]
    fn signature_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("fn compute_inner(x: i64, y: i64) -> i64", "fn compute_inner(x: i64, y: i32) -> i64");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn pub_fn_body_edit_is_body_only() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("compute_inner(x, y)", "compute_inner(x, y) + 0");
        let curr = fingerprint_source(&edited).unwrap();
        assert_eq!(
            evaluate_gate(&prev, &curr),
            GateDecision::BodyOnly {
                changed_fns: vec!["compute".into()]
            }
        );
    }

    #[test]
    fn pub_fn_signature_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace(
            "pub fn compute(x: i64, y: i64) -> i64",
            "pub fn compute(x: i64, y: i32) -> i64",
        );
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));

        let vis_edited = BASE_SRC.replace(
            "pub fn compute(x: i64, y: i64) -> i64",
            "pub(crate) fn compute(x: i64, y: i64) -> i64",
        );
        let vis_curr = fingerprint_source(&vis_edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &vis_curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn pub_inline_fn_edit_triggers_fallback() {
        let src = r#"
#[inline]
pub fn fast_add(x: i64, y: i64) -> i64 {
    x + y
}
"#;
        let prev = fingerprint_source(src).unwrap();
        let edited = src.replace("x + y", "x + y + 1");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn rpit_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("xs.iter().copied()", "xs.iter().map(|v| *v)");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn const_fn_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("pub const fn magic() -> u32 {\n    1\n}", "pub const fn magic() -> u32 {\n    2\n}");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn generic_fn_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("fn generic_helper<T>(v: T) -> T {\n    v\n}", "fn generic_helper<T>(v: T) -> T {\n    let x = v; x\n}");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn inline_fn_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("x * 2", "x * 3");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn macro_edit_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("$x + 1", "$x + 2");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn nested_impl_in_private_body_triggers_fallback() {
        let prev = fingerprint_source(BASE_SRC).unwrap();
        let edited = BASE_SRC.replace("x + y + 1", "struct Local; impl Default for Local { fn default() -> Self { Local } } x + y + 1");
        let curr = fingerprint_source(&edited).unwrap();
        assert!(matches!(evaluate_gate(&prev, &curr), GateDecision::Fallback { .. }));
    }

    #[test]
    fn syntax_error_fails_closed() {
        let bad = BASE_SRC.replace("x + y + 1", "x + y + ");
        assert!(fingerprint_source(&bad).is_err());
    }
}
