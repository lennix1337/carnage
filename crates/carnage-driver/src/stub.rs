use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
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
                    if has_unsafe_stub_attr(&im.attrs) {
                        continue;
                    }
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
}
