use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use syn::visit::Visit;
use syn::{Block, Item, ItemFn, ReturnType, Signature, Type, Visibility};

struct LineIndex {
    line_starts: Vec<usize>,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (i, b) in src.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Self { line_starts }
    }

    /// Convert 1-indexed line and 0-indexed UTF-8 column (from `proc_macro2::LineColumn`) to byte offset.
    fn offset(&self, lc: proc_macro2::LineColumn, src: &str) -> Option<usize> {
        let line_idx = lc.line.checked_sub(1)?;
        let line_start = *self.line_starts.get(line_idx)?;
        let rest = src.get(line_start..)?;
        let mut col = 0usize;
        for (byte_rel, _) in rest.char_indices() {
            if col == lc.column {
                return Some(line_start + byte_rel);
            }
            col += 1;
        }
        if col == lc.column {
            Some(line_start + rest.len())
        } else {
            None
        }
    }
}

struct ImplTraitFinder {
    found: bool,
}

impl<'ast> Visit<'ast> for ImplTraitFinder {
    fn visit_type_impl_trait(&mut self, _: &'ast syn::TypeImplTrait) {
        self.found = true;
    }
}

struct BodyHazardFinder {
    hazard: bool,
}

impl<'ast> Visit<'ast> for BodyHazardFinder {
    fn visit_item(&mut self, item: &'ast Item) {
        if self.hazard {
            return;
        }
        match item {
            Item::Macro(_)
            | Item::Static(_)
            | Item::ForeignMod(_)
            | Item::Type(_)
            | Item::Impl(_) => {
                self.hazard = true;
                return;
            }
            Item::Const(c) if !matches!(c.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            Item::Fn(f) => {
                if !matches!(f.vis, Visibility::Inherited) || has_unsafe_stub_attr(&f.attrs) {
                    self.hazard = true;
                    return;
                }
            }
            Item::Struct(s) if !matches!(s.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            Item::Enum(e) if !matches!(e.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            Item::Trait(t) if !matches!(t.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            Item::Union(u) if !matches!(u.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            Item::Use(u) if !matches!(u.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            Item::Mod(m) if m.content.is_none() || !matches!(m.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
            }
            _ => {}
        }
        syn::visit::visit_item(self, item);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if self.hazard {
            return;
        }
        let ident = mac.path.segments.last().map(|s| s.ident.to_string());
        if matches!(
            ident.as_deref(),
            Some("include" | "include_str" | "include_bytes" | "macro_rules")
        ) {
            self.hazard = true;
            return;
        }
        syn::visit::visit_macro(self, mac);
    }
}

fn is_inline_never(attr: &syn::Attribute) -> bool {
    if let syn::Meta::List(list) = &attr.meta {
        let mut tokens = list.tokens.clone().into_iter();
        if let Some(proc_macro2::TokenTree::Ident(ident)) = tokens.next() {
            return ident == "never" && tokens.next().is_none();
        }
    }
    false
}

fn has_unsafe_stub_attr(attrs: &[syn::Attribute]) -> bool {
    for attr in attrs {
        let path = attr.path();
        if path.is_ident("doc") || path.is_ident("allow") {
            continue;
        }
        if path.is_ident("inline") {
            if is_inline_never(attr) {
                continue;
            }
            return true;
        }
        return true;
    }
    false
}

fn is_builtin_attr(attr: &syn::Attribute) -> bool {
    // Deliberately excludes `derive` and `cfg_attr` so proc-macro derives (`clap`, `schemars`,
    // custom derives) and conditional attributes always keep their doc comments intact.
    const BUILTINS: &[&str] = &[
        "doc",
        "allow",
        "warn",
        "deny",
        "forbid",
        "expect",
        "cfg",
        "repr",
        "must_use",
        "deprecated",
        "non_exhaustive",
        "automatically_derived",
        "inline",
        "cold",
        "track_caller",
        "target_feature",
        "no_mangle",
        "export_name",
        "link_name",
        "link_section",
        "used",
        "path",
        "test",
        "ignore",
        "should_panic",
    ];
    let path = attr.path();
    BUILTINS.iter().any(|name| path.is_ident(name))
}

fn is_ordinary_non_macro_attrs(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().all(is_builtin_attr)
}

fn is_strippable_doc_attr(attr: &syn::Attribute) -> bool {
    matches!(
        &attr.meta,
        syn::Meta::NameValue(nv)
            if nv.path.is_ident("doc")
                && matches!(
                    &nv.value,
                    syn::Expr::Lit(syn::ExprLit {
                        lit: syn::Lit::Str(_),
                        ..
                    })
                )
    )
}

struct MacroTypeFinder {
    found: bool,
}

impl<'ast> Visit<'ast> for MacroTypeFinder {
    fn visit_type_macro(&mut self, _: &'ast syn::TypeMacro) {
        self.found = true;
    }
}

fn can_stub_fn(attrs: &[syn::Attribute], sig: &Signature, block: &Block) -> bool {
    // Strictly mirror `crates/carnage/src/gate.rs::check_sig_and_body_eligibility`.
    if has_unsafe_stub_attr(attrs)
        || sig.constness.is_some()
        || sig.asyncness.is_some()
        || sig.unsafety.is_some()
        || sig.abi.is_some()
        || !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
    {
        return false;
    }
    if let ReturnType::Type(_, ty) = &sig.output
        && matches!(ty.as_ref(), Type::Infer(_))
    {
        return false;
    }
    // Rejects `impl Trait` in BOTH argument position (APIT) and return position (RPIT).
    let mut impl_trait = ImplTraitFinder { found: false };
    impl_trait.visit_signature(sig);
    if impl_trait.found {
        return false;
    }
    let mut mty = MacroTypeFinder { found: false };
    mty.visit_signature(sig);
    if mty.found {
        return false;
    }
    let mut haz = BodyHazardFinder { hazard: false };
    haz.visit_block(block);
    !haz.hazard
}

struct Edit {
    start: usize,
    end: usize,
    replacement: &'static str,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn has_tait(items: &[Item]) -> bool {
    for item in items {
        if let Item::Type(ty) = item {
            let mut rpit = ImplTraitFinder { found: false };
            rpit.visit_type(&ty.ty);
            if rpit.found {
                return true;
            }
        }
    }
    false
}

struct StubCollector<'a> {
    src: &'a str,
    lines: &'a LineIndex,
    edits: Vec<Edit>,
}

impl<'a> StubCollector<'a> {
    fn record_block(&mut self, block: &Block) {
        let sp = block.brace_token.span.join();
        let Some(start) = self.lines.offset(sp.start(), self.src) else {
            return;
        };
        let Some(end) = self.lines.offset(sp.end(), self.src) else {
            return;
        };
        // Only stub bodies larger than `{ loop {} }` (11 bytes) that actually start with `{` and end with `}`.
        if end > start + 14
            && self.src.as_bytes().get(start) == Some(&b'{')
            && self.src.as_bytes().get(end - 1) == Some(&b'}')
        {
            self.edits.push(Edit {
                start,
                end,
                replacement: "{ loop {} }",
            });
        }
    }

    fn record_doc_attrs(&mut self, attrs: &[syn::Attribute]) {
        let bytes = self.src.as_bytes();
        for attr in attrs {
            if !is_strippable_doc_attr(attr) {
                continue;
            }
            let Some(mut start) = self.lines.offset(attr.pound_token.span.start(), self.src) else {
                continue;
            };
            let Some(mut end) = self
                .lines
                .offset(attr.bracket_token.span.join().end(), self.src)
            else {
                continue;
            };
            if start >= end || end > bytes.len() {
                continue;
            }

            // If this doc comment/attribute occupies an entire line, remove leading spaces and the trailing newline.
            let mut line_start = start;
            while line_start > 0 && matches!(bytes[line_start - 1], b' ' | b'\t') {
                line_start -= 1;
            }
            let at_line_start = line_start == 0 || bytes[line_start - 1] == b'\n';

            let mut line_end = end;
            while line_end < bytes.len() && matches!(bytes[line_end], b' ' | b'\t') {
                line_end += 1;
            }
            let at_line_end = if line_end < bytes.len() && bytes[line_end] == b'\n' {
                line_end += 1;
                true
            } else if line_end + 1 < bytes.len()
                && bytes[line_end] == b'\r'
                && bytes[line_end + 1] == b'\n'
            {
                line_end += 2;
                true
            } else {
                false
            };

            let replacement = if at_line_start && at_line_end {
                start = line_start;
                end = line_end;
                ""
            } else if start > 0
                && end < bytes.len()
                && is_ident_byte(bytes[start - 1])
                && is_ident_byte(bytes[end])
            {
                " "
            } else {
                ""
            };

            self.edits.push(Edit {
                start,
                end,
                replacement,
            });
        }
    }

    fn visit_items(&mut self, items: &[Item]) {
        // Fail closed on modules that declare TAIT (`type Foo = impl Trait`) since sibling bodies may define it.
        if has_tait(items) {
            return;
        }
        for item in items {
            match item {
                Item::Fn(ItemFn {
                    vis,
                    attrs,
                    sig,
                    block,
                }) => {
                    if can_stub_fn(attrs, sig, block) {
                        self.record_block(block);
                        // Preserve `pub` docs so `#![deny(missing_docs)]` / `-D missing-docs` crates compile cleanly.
                        if matches!(vis, syn::Visibility::Inherited) {
                            self.record_doc_attrs(attrs);
                        }
                    }
                }
                Item::Impl(ii) => {
                    if ii.trait_.is_none()
                        && ii.attrs.is_empty()
                        && ii.generics.params.is_empty()
                        && ii.generics.where_clause.is_none()
                    {
                        for sub in &ii.items {
                            match sub {
                                syn::ImplItem::Fn(m) => {
                                    if can_stub_fn(&m.attrs, &m.sig, &m.block) {
                                        self.record_block(&m.block);
                                        if matches!(m.vis, syn::Visibility::Inherited) {
                                            self.record_doc_attrs(&m.attrs);
                                        }
                                    }
                                }
                                syn::ImplItem::Const(c)
                                    if matches!(c.vis, syn::Visibility::Inherited)
                                        && is_ordinary_non_macro_attrs(&c.attrs) =>
                                {
                                    self.record_doc_attrs(&c.attrs);
                                }
                                syn::ImplItem::Type(t)
                                    if matches!(t.vis, syn::Visibility::Inherited)
                                        && is_ordinary_non_macro_attrs(&t.attrs) =>
                                {
                                    self.record_doc_attrs(&t.attrs);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Item::Struct(s)
                    if matches!(s.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&s.attrs) =>
                {
                    self.record_doc_attrs(&s.attrs);
                    for field in &s.fields {
                        if matches!(field.vis, syn::Visibility::Inherited)
                            && is_ordinary_non_macro_attrs(&field.attrs)
                        {
                            self.record_doc_attrs(&field.attrs);
                        }
                    }
                }
                Item::Enum(e)
                    if matches!(e.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&e.attrs) =>
                {
                    self.record_doc_attrs(&e.attrs);
                    for variant in &e.variants {
                        if is_ordinary_non_macro_attrs(&variant.attrs) {
                            self.record_doc_attrs(&variant.attrs);
                            for field in &variant.fields {
                                if is_ordinary_non_macro_attrs(&field.attrs) {
                                    self.record_doc_attrs(&field.attrs);
                                }
                            }
                        }
                    }
                }
                Item::Union(u)
                    if matches!(u.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&u.attrs) =>
                {
                    self.record_doc_attrs(&u.attrs);
                    for field in &u.fields.named {
                        if matches!(field.vis, syn::Visibility::Inherited)
                            && is_ordinary_non_macro_attrs(&field.attrs)
                        {
                            self.record_doc_attrs(&field.attrs);
                        }
                    }
                }
                Item::Trait(it)
                    if matches!(it.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&it.attrs) =>
                {
                    self.record_doc_attrs(&it.attrs);
                }
                Item::Type(t)
                    if matches!(t.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&t.attrs) =>
                {
                    self.record_doc_attrs(&t.attrs);
                }
                Item::Const(c)
                    if matches!(c.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&c.attrs) =>
                {
                    self.record_doc_attrs(&c.attrs);
                }
                Item::Static(s)
                    if matches!(s.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&s.attrs) =>
                {
                    self.record_doc_attrs(&s.attrs);
                }
                Item::Use(u)
                    if matches!(u.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&u.attrs) =>
                {
                    self.record_doc_attrs(&u.attrs);
                }
                Item::Mod(im) => {
                    if matches!(im.vis, syn::Visibility::Inherited)
                        && is_ordinary_non_macro_attrs(&im.attrs)
                    {
                        self.record_doc_attrs(&im.attrs);
                    }
                    if !has_unsafe_stub_attr(&im.attrs)
                        && let Some((_, sub)) = &im.content
                    {
                        self.visit_items(sub);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Replace eligible concrete function bodies in an unchanged sibling `.rs` file with `{ loop {} }`
/// and strip non-semantic doc comments on stubbed or ordinary non-macro items, preserving every
/// signature, type, trait, const, async/RPIT/APIT body, semantic attribute, and macro verbatim.
pub fn stub_sibling_source(src: &str) -> String {
    let Ok(file) = syn::parse_file(src) else {
        return src.to_string();
    };
    if has_tait(&file.items) {
        return src.to_string();
    }
    let lines = LineIndex::new(src);
    let mut col = StubCollector {
        src,
        lines: &lines,
        edits: Vec::new(),
    };
    // Preserve crate-level inner docs (`//!`, `#![doc = ...]`) so `#![deny(missing_docs)]`
    // and `-D missing-docs` crates compile cleanly when sibling files are stubbed.
    col.visit_items(&file.items);
    if col.edits.is_empty() {
        return src.to_string();
    }

    col.edits.sort_by_key(|e| e.start);
    // Filter out any overlapping edits defensively
    let mut merged: Vec<Edit> = Vec::with_capacity(col.edits.len());
    for edit in col.edits {
        if let Some(last) = merged.last()
            && edit.start < last.end
        {
            continue;
        }
        merged.push(edit);
    }

    let mut out = String::with_capacity(src.len() / 2);
    let mut cursor = 0usize;
    for edit in merged {
        out.push_str(&src[cursor..edit.start]);
        out.push_str(edit.replacement);
        cursor = edit.end;
    }
    out.push_str(&src[cursor..]);
    out
}

pub(crate) fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct FileStamp {
    mtime: SystemTime,
    len: u64,
}

#[derive(Clone)]
struct CachedStub {
    stamp: Option<FileStamp>,
    content_hash: u64,
    len: usize,
    stubbed: String,
}

#[derive(Default)]
struct StubCacheCounters {
    stat_hits: AtomicUsize,
    hash_hits: AtomicUsize,
    parses: AtomicUsize,
    canon_hits: AtomicUsize,
    canon_misses: AtomicUsize,
}

#[cfg(test)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StubCacheStats {
    pub stat_hits: usize,
    pub hash_hits: usize,
    pub parses: usize,
    pub canon_hits: usize,
    pub canon_misses: usize,
}

/// Thread-safe resident RAM cache of stubbed sibling `.rs` files and canonical paths.
///
/// Fast path checks `(mtime, len)` via a single `stat` syscall and skips `fs::read_to_string`,
/// hashing, and `syn::parse_file` when unchanged. On stamp change, falls back to `(content_hash, len)`
/// before re-parsing.
#[derive(Default, Clone)]
pub struct StubCache {
    inner: Arc<Mutex<HashMap<PathBuf, CachedStub>>>,
    canon_paths: Arc<Mutex<HashMap<PathBuf, PathBuf>>>,
    counters: Arc<StubCacheCounters>,
}

impl StubCache {
    pub fn canonicalize_cached(&self, path: &Path, cwd: &Path) -> PathBuf {
        let key = if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        };
        {
            let guard = self.canon_paths.lock().unwrap();
            if let Some(canon) = guard.get(&key) {
                self.counters.canon_hits.fetch_add(1, Ordering::Relaxed);
                return canon.clone();
            }
        }
        let canon = fs::canonicalize(&key).unwrap_or_else(|_| key.clone());
        self.counters.canon_misses.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.canon_paths.lock().unwrap();
        guard.insert(key, canon.clone());
        canon
    }

    pub fn get_or_stub(&self, path: &Path) -> std::io::Result<String> {
        let meta = fs::metadata(path)?;
        let now = SystemTime::now();
        // Racy-mtime guard: only trust `(mtime, len)` when mtime is strictly older than 2s
        // to avoid stale stubs on same-tick, same-length overwrites.
        let stamp = meta.modified().ok().and_then(|mtime| {
            let age = now.duration_since(mtime).ok()?;
            if age >= std::time::Duration::from_secs(2) {
                Some(FileStamp {
                    mtime,
                    len: meta.len(),
                })
            } else {
                None
            }
        });

        if stamp.is_some() {
            let guard = self.inner.lock().unwrap();
            if let Some(entry) = guard.get(path) {
                if entry.stamp == stamp {
                    self.counters.stat_hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(entry.stubbed.clone());
                }
            }
        }

        let raw = fs::read_to_string(path)?;
        let content_hash = fnv1a_64(raw.as_bytes());
        let len = raw.len();

        {
            let mut guard = self.inner.lock().unwrap();
            if let Some(entry) = guard.get_mut(path) {
                if entry.content_hash == content_hash && entry.len == len {
                    entry.stamp = stamp;
                    self.counters.hash_hits.fetch_add(1, Ordering::Relaxed);
                    return Ok(entry.stubbed.clone());
                }
            }
        }

        let stubbed = stub_sibling_source(&raw);
        self.counters.parses.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.inner.lock().unwrap();
        guard.insert(
            path.to_path_buf(),
            CachedStub {
                stamp,
                content_hash,
                len,
                stubbed: stubbed.clone(),
            },
        );
        Ok(stubbed)
    }

    #[cfg(test)]
    pub fn stats(&self) -> StubCacheStats {
        StubCacheStats {
            stat_hits: self.counters.stat_hits.load(Ordering::Relaxed),
            hash_hits: self.counters.hash_hits.load(Ordering::Relaxed),
            parses: self.counters.parses.load(Ordering::Relaxed),
            canon_hits: self.counters.canon_hits.load(Ordering::Relaxed),
            canon_misses: self.counters.canon_misses.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_concrete_fn_preserves_signatures() {
        let src = r#"
#[allow(dead_code)]
/// Doc comment is safe to keep.
pub fn normal_fn(x: i64, y: i64) -> i64 {
    let a = x + y;
    let b = a * 2;
    b + 3
}

pub struct Calc;

impl Calc {
    pub fn add(&self, x: i64, y: i64) -> i64 {
        let sum = x + y;
        sum * 2
    }
}
"#;
        let out = stub_sibling_source(src);
        assert!(
            out.contains("pub fn normal_fn(x: i64, y: i64) -> i64 { loop {} }"),
            "{out}"
        );
        assert!(
            out.contains("pub fn add(&self, x: i64, y: i64) -> i64 { loop {} }"),
            "{out}"
        );
    }

    #[test]
    fn preserves_attributed_const_async_rpit_macro_return_and_body_macros() {
        let src = r#"
#[inline]
pub fn inline_fn(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

#[async_trait]
pub fn async_trait_fn(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

pub const fn const_fn(x: i64) -> i64 {
    let a = x + 1;
    a + 2
}

pub async fn async_fn(x: i64) -> i64 {
    let a = x + 1;
    a + 2
}

pub fn rpit_fn(xs: &[i64]) -> impl Iterator<Item = i64> + '_ {
    xs.iter().copied()
}

pub fn macro_ret_fn(x: i64) -> my_ret_ty!(i64) {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

pub fn macro_holder() -> i64 {
    macro_rules! m { () => { 1 }; }
    m!()
}
"#;
        let out = stub_sibling_source(src);
        assert!(
            !out.contains("{ loop {} }"),
            "none of these functions should be stubbed:\n{out}"
        );
        assert_eq!(out, src);
    }

    #[test]
    fn skips_entire_file_when_tait_is_present() {
        let src = r#"
type Hidden = impl core::fmt::Debug;

pub fn normal_sibling(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}
"#;
        let out = stub_sibling_source(src);
        assert!(!out.contains("{ loop {} }"), "{out}");
        assert_eq!(out, src);
    }

    #[test]
    fn stub_cache_invalidates_on_same_length_content_edit() {
        let dir = std::env::temp_dir().join(format!("brs_stub_cache_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sibling.rs");

        let v1 = "pub fn alpha_fn(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    b + 3\n}\n";
        let v2 = "pub fn bravo_fn(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    b + 3\n}\n";
        assert_eq!(v1.len(), v2.len());
        assert_ne!(fnv1a_64(v1.as_bytes()), fnv1a_64(v2.as_bytes()));

        let cache = StubCache::default();

        fs::write(&path, v1).unwrap();
        let out1 = cache.get_or_stub(&path).unwrap();
        assert_eq!(out1, "pub fn alpha_fn(x: i64) -> i64 { loop {} }\n");

        // Cache hit on unchanged content.
        let out1_cached = cache.get_or_stub(&path).unwrap();
        assert_eq!(out1_cached, out1);

        // Same-length overwrite must invalidate the cache even within the same mtime tick.
        fs::write(&path, v2).unwrap();
        let out2 = cache.get_or_stub(&path).unwrap();
        assert_eq!(out2, "pub fn bravo_fn(x: i64) -> i64 { loop {} }\n");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stub_cache_hit_without_reparsing_and_cached_canonicalize() {
        let dir = std::env::temp_dir().join(format!(
            "brs_stub_cache_hit_test_{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let rel = Path::new("sibling_hit.rs");
        let abs = dir.join(rel);
        let src = "pub fn stable_fn(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    b + 3\n}\n";
        fs::write(&abs, src).unwrap();

        let cache = StubCache::default();
        let canon1 = cache.canonicalize_cached(rel, &dir);
        let canon2 = cache.canonicalize_cached(rel, &dir);
        assert_eq!(canon1, canon2);

        let out1 = cache.get_or_stub(&canon1).unwrap();
        let out2 = cache.get_or_stub(&canon1).unwrap();
        assert_eq!(out1, "pub fn stable_fn(x: i64) -> i64 { loop {} }\n");
        assert_eq!(out2, out1);

        // Freshly written (<2s racy window) hits content-hash cache without re-parsing.
        let stats_racy = cache.stats();
        assert_eq!(stats_racy.canon_misses, 1, "expected 1 canonicalize syscall");
        assert_eq!(stats_racy.canon_hits, 1, "expected 1 canonicalize cache hit");
        assert_eq!(stats_racy.parses, 1, "expected only 1 syn parse");
        assert_eq!(stats_racy.hash_hits, 1, "racy mtime must verify content hash");

        // Once mtime is settled (>=2s old), stat fast path skips file reads completely.
        let old_time = SystemTime::now() - std::time::Duration::from_secs(5);
        fs::File::options()
            .write(true)
            .open(&canon1)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let _ = cache.get_or_stub(&canon1).unwrap(); // populates settled stamp (hash hit)
        let out3 = cache.get_or_stub(&canon1).unwrap(); // hits stat fast path!
        assert_eq!(out3, out1);

        let stats = cache.stats();
        assert_eq!(stats.parses, 1, "expected only 1 syn parse across settled hits");
        assert_eq!(stats.stat_hits, 1, "expected stat fast-path hit on settled file");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stub_cache_invalidates_on_file_edit() {
        let dir = std::env::temp_dir().join(format!(
            "brs_stub_cache_edit_test_{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("edited.rs");

        let v1 = "pub fn v1_fn(x: i64) -> i64 {\n    let a = x + 1;\n    let b = a * 2;\n    b + 3\n}\n";
        let v2 = "pub fn v2_fn_longer(x: i64, y: i64) -> i64 {\n    let a = x + y;\n    let b = a * 2;\n    b + 3\n}\n";
        let cache = StubCache::default();

        fs::write(&path, v1).unwrap();
        let out1 = cache.get_or_stub(&path).unwrap();
        assert_eq!(out1, "pub fn v1_fn(x: i64) -> i64 { loop {} }\n");
        assert_eq!(cache.stats().parses, 1);

        fs::write(&path, v2).unwrap();
        let out2 = cache.get_or_stub(&path).unwrap();
        assert_eq!(out2, "pub fn v2_fn_longer(x: i64, y: i64) -> i64 { loop {} }\n");
        assert_eq!(cache.stats().parses, 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unified_gate_eligibility_rejects_hazards_and_allows_inline_never() {
        let src = r#"
#[inline(never)]
#[allow(dead_code)]
/// Allowed inline(never) concrete fn should be stubbed.
pub fn allowed_inline_never(x: i64, y: i64) -> i64 {
    let a = x + y;
    let b = a * 2;
    b + 3
}

#[inline(always)]
pub fn rejected_inline_always(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

pub fn rejected_apit(x: impl Copy) -> usize {
    let _ = x;
    let a = 1usize;
    a + 2
}

pub unsafe fn rejected_unsafe(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

pub extern "C" fn rejected_abi(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

pub fn rejected_generic<T>(x: T) -> T {
    let y = x;
    let z = y;
    z
}

pub fn rejected_where(x: i64) -> i64
where
    i64: Copy,
{
    let a = x + 1;
    let b = a * 2;
    b + 3
}

pub fn rejected_nested_impl(x: i64) -> i64 {
    struct Local;
    impl Default for Local {
        fn default() -> Self {
            Local
        }
    }
    x + 1
}

pub fn rejected_nested_static(x: i64) -> i64 {
    static S: i64 = 1;
    x + S
}

pub fn rejected_nested_type(x: i64) -> i64 {
    type LocalI64 = i64;
    let a: LocalI64 = x + 1;
    a + 2
}

pub fn rejected_nested_extern(x: i64) -> i64 {
    unsafe extern "C" {
        fn ext_sym() -> i64;
    }
    x + 1
}

pub fn rejected_out_of_line_mod(x: i64) -> i64 {
    mod external_sub;
    let a = x + 1;
    a + 2
}

pub fn rejected_nested_pub_const(x: i64) -> i64 {
    pub const C: i64 = 7;
    x + C
}

pub fn rejected_asset_macro() -> &'static str {
    let s = include_str!("Cargo.toml");
    s
}

pub struct Boxed<T>(T);

impl<T> Boxed<T> {
    pub fn generic_impl_method(&self) -> usize {
        let a = 1usize;
        let b = a + 2;
        b + 3
    }
}

pub trait Marker {
    fn mark(&self) -> i64;
}

impl Marker for Boxed<i64> {
    fn mark(&self) -> i64 {
        let a = self.0 + 1;
        let b = a * 2;
        b + 3
    }
}

#[allow(dead_code)]
impl Boxed<i64> {
    pub fn attributed_impl_method(&self) -> i64 {
        let a = self.0 + 1;
        let b = a * 2;
        b + 3
    }
}
"#;
        let out = stub_sibling_source(src);
        assert!(
            out.contains("pub fn allowed_inline_never(x: i64, y: i64) -> i64 { loop {} }"),
            "expected #[inline(never)] fn to be stubbed:\n{out}"
        );
        assert!(
            out.contains("Allowed inline(never)"),
            "expected pub fn doc comment to be preserved for missing_docs crates:\n{out}"
        );
        // Only `allowed_inline_never` should have been stubbed!
        assert_eq!(
            out.matches("{ loop {} }").count(),
            1,
            "unexpected extra stubbed bodies:\n{out}"
        );
        // Verify stubbed output is still valid Rust.
        syn::parse_file(&out).expect("stubbed output must parse as valid Rust");
    }

    #[test]
    fn strips_private_doc_comments_preserves_pub_and_derive_docs_and_reduces_bytes() {
        let src = r#"//! Crate-level inner documentation must stay for missing_docs crates.
#![deny(missing_docs)]
#![allow(dead_code)]

/// Public derive struct docs MUST stay for clap/schemars/missing_docs.
#[derive(Debug, Clone)]
pub struct PublicCli {
    /// Public flag description read by derive proc macros.
    pub flag: bool,
}

/// Private helper struct documentation explaining internal queue layout.
/// Second paragraph of private documentation that rustc never needs for missing_docs.
#[repr(C)]
#[cfg(unix)]
struct PrivateHandle {
    /// Private field documentation explaining the worker identifier.
    /// More private field prose that rustc_driver does not need to re-lex.
    id: u64,
    #[doc = "Explicit private field doc attr."]
    flags: u32,
}

/// Private enum documentation explaining internal state transitions in detail.
enum PrivateState {
    /// Idle variant documentation with multi-line explanation.
    Idle,
    /// Running variant documentation with multi-line explanation.
    Running {
        /// Epoch counter documentation.
        epoch: u64,
    },
}

/// Private concrete function documentation line 1.
/// Private concrete function documentation line 2.
/// Private concrete function documentation line 3.
#[doc = "Private concrete fn explicit doc attr."]
#[allow(unused_variables)]
fn schedule_work(h: &PrivateHandle, count: u64) -> u64 {
    let mut acc = h.id;
    for i in 0..count {
        acc = acc.wrapping_add(i * 31 + u64::from(h.flags));
    }
    acc
}

/// Macro-attributed fn doc comment must be preserved verbatim.
#[custom_proc_macro]
fn macro_fn(x: i64) -> i64 {
    let a = x + 1;
    let b = a * 2;
    b + 3
}

/// Asset-backed doc attribute must be preserved verbatim.
#[doc = include_str!("README.md")]
const VERSION: &str = "1.0.0";
"#;
        let out = stub_sibling_source(src);
        syn::parse_file(&out).expect("stripped+stubbed output must parse as valid Rust");

        // Private doc comments stripped.
        assert!(!out.contains("Private helper struct documentation"), "{out}");
        assert!(!out.contains("Private field documentation"), "{out}");
        assert!(!out.contains("Explicit private field doc attr"), "{out}");
        assert!(!out.contains("Private enum documentation"), "{out}");
        assert!(!out.contains("Idle variant documentation"), "{out}");
        assert!(!out.contains("Private concrete function documentation"), "{out}");
        assert!(!out.contains("Private concrete fn explicit doc attr"), "{out}");

        // Crate-level, pub, and derive doc comments preserved!
        assert!(out.contains("Crate-level inner documentation must stay"), "{out}");
        assert!(out.contains("Public derive struct docs MUST stay"), "{out}");
        assert!(out.contains("Public flag description read by derive proc macros"), "{out}");

        // Semantic attrs preserved.
        assert!(out.contains("#![deny(missing_docs)]"), "{out}");
        assert!(out.contains("#![allow(dead_code)]"), "{out}");
        assert!(out.contains("#[derive(Debug, Clone)]"), "{out}");
        assert!(out.contains("#[repr(C)]"), "{out}");
        assert!(out.contains("#[cfg(unix)]"), "{out}");
        assert!(out.contains("#[allow(unused_variables)]"), "{out}");
        assert!(out.contains("#[doc = include_str!(\"README.md\")]"), "{out}");

        // Macro-attributed fn and its doc comment preserved verbatim.
        assert!(out.contains("Macro-attributed fn doc comment must be preserved"), "{out}");
        assert!(out.contains("#[custom_proc_macro]"), "{out}");

        // Concrete body stubbed.
        assert!(
            out.contains("fn schedule_work(h: &PrivateHandle, count: u64) -> u64 { loop {} }"),
            "{out}"
        );

        let before = src.len();
        let after = out.len();
        let pct = ((before - after) as f64 / before as f64) * 100.0;
        assert!(
            pct >= 35.0,
            "expected >=35% byte reduction on private-doc fixture, got {pct:.1}% ({before}B -> {after}B)"
        );
    }
}
