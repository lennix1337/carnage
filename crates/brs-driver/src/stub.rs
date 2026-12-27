use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use syn::visit::Visit;
use syn::{Block, Item, ItemFn, Signature, Visibility};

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
            Item::Macro(_) | Item::Impl(_) => {
                self.hazard = true;
                return;
            }
            Item::Fn(f) if !matches!(f.vis, Visibility::Inherited) => {
                self.hazard = true;
                return;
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
            _ => {}
        }
        syn::visit::visit_item(self, item);
    }
}

fn has_unsafe_stub_attr(attrs: &[syn::Attribute]) -> bool {
    for attr in attrs {
        let path = attr.path();
        if path.is_ident("doc") || path.is_ident("allow") {
            continue;
        }
        return true;
    }
    false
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
    // Fail-closed: never stub functions with proc-macro/cfg/inline/test attrs, const fn, or async fn.
    if has_unsafe_stub_attr(attrs) || sig.constness.is_some() || sig.asyncness.is_some() {
        return false;
    }
    let mut rpit = ImplTraitFinder { found: false };
    rpit.visit_signature(sig);
    if rpit.found {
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

struct StubCollector<'a> {
    src: &'a str,
    lines: &'a LineIndex,
    ranges: Vec<(usize, usize)>,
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
            self.ranges.push((start, end));
        }
    }

    fn visit_items(&mut self, items: &[Item]) {
        // Fail closed on files that declare TAIT (`type Foo = impl Trait`) since sibling bodies may define it.
        for item in items {
            if let Item::Type(ty) = item {
                let mut rpit = ImplTraitFinder { found: false };
                rpit.visit_type(&ty.ty);
                if rpit.found {
                    return;
                }
            }
        }
        for item in items {
            match item {
                Item::Fn(ItemFn { attrs, sig, block, .. }) => {
                    if can_stub_fn(attrs, sig, block) {
                        self.record_block(block);
                    }
                }
                Item::Impl(ii) => {
                    if has_unsafe_stub_attr(&ii.attrs) {
                        continue;
                    }
                    for sub in &ii.items {
                        if let syn::ImplItem::Fn(m) = sub {
                            if can_stub_fn(&m.attrs, &m.sig, &m.block) {
                                self.record_block(&m.block);
                            }
                        }
                    }
                }
                Item::Trait(it) => {
                    if has_unsafe_stub_attr(&it.attrs) {
                        continue;
                    }
                    for sub in &it.items {
                        if let syn::TraitItem::Fn(m) = sub {
                            if let Some(block) = &m.default {
                                if can_stub_fn(&m.attrs, &m.sig, block) {
                                    self.record_block(block);
                                }
                            }
                        }
                    }
                }
                Item::Mod(im) => {
                    if let Some((_, sub)) = &im.content {
                        self.visit_items(sub);
                    }
                }
                _ => {}
            }
        }
    }
}

/// Replace eligible concrete function bodies in an unchanged sibling `.rs` file with `{ loop {} }`,
/// preserving every signature, type, trait, const, async/RPIT body, and macro verbatim.
pub fn stub_sibling_source(src: &str) -> String {
    let Ok(file) = syn::parse_file(src) else {
        return src.to_string();
    };
    let lines = LineIndex::new(src);
    let mut col = StubCollector {
        src,
        lines: &lines,
        ranges: Vec::new(),
    };
    col.visit_items(&file.items);
    if col.ranges.is_empty() {
        return src.to_string();
    }

    col.ranges.sort_by_key(|r| r.0);
    // Filter out any overlapping ranges defensively
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(col.ranges.len());
    for (s, e) in col.ranges {
        if let Some(last) = merged.last() {
            if s < last.1 {
                continue;
            }
        }
        merged.push((s, e));
    }

    let mut out = String::with_capacity(src.len() / 2);
    let mut cursor = 0usize;
    for (s, e) in merged {
        out.push_str(&src[cursor..s]);
        out.push_str("{ loop {} }");
        cursor = e;
    }
    out.push_str(&src[cursor..]);
    out
}

#[derive(Clone)]
struct CachedStub {
    mtime: SystemTime,
    len: u64,
    stubbed: String,
}

/// Thread-safe resident RAM cache of stubbed sibling `.rs` files.
#[derive(Default, Clone)]
pub struct StubCache {
    inner: Arc<Mutex<HashMap<PathBuf, CachedStub>>>,
}

impl StubCache {
    pub fn get_or_stub(&self, path: &Path) -> std::io::Result<String> {
        let meta = fs::metadata(path)?;
        let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let len = meta.len();

        {
            let guard = self.inner.lock().unwrap();
            if let Some(entry) = guard.get(path) {
                if entry.mtime == mtime && entry.len == len {
                    return Ok(entry.stubbed.clone());
                }
            }
        }

        let raw = fs::read_to_string(path)?;
        let stubbed = stub_sibling_source(&raw);
        let mut guard = self.inner.lock().unwrap();
        guard.insert(
            path.to_path_buf(),
            CachedStub {
                mtime,
                len,
                stubbed: stubbed.clone(),
            },
        );
        Ok(stubbed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stubs_concrete_fn_preserves_const_async_rpit_and_macros() {
        let src = r#"
pub fn normal_fn(x: i64) -> i64 {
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

pub fn macro_holder() -> i64 {
    macro_rules! m { () => { 1 }; }
    m!()
}
"#;
        let out = stub_sibling_source(src);
        assert!(out.contains("pub fn normal_fn(x: i64) -> i64 { loop {} }"), "{out}");
        assert!(out.contains("pub const fn const_fn(x: i64) -> i64 {\n    let a = x + 1;"), "{out}");
        assert!(out.contains("pub async fn async_fn(x: i64) -> i64 {\n    let a = x + 1;"), "{out}");
        assert!(out.contains("xs.iter().copied()"), "{out}");
        assert!(out.contains("macro_rules! m"), "{out}");
    }
}
