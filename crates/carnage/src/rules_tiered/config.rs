//! Workspace and per-crate `[metadata.carnage]` pack, capability, and rule-toggle config.

use std::collections::BTreeSet;

use serde::Serialize;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct WorkspaceTiers {
    pub explicit: bool,
    pub fast: bool,
    pub safe: bool,
    pub live: bool,
    pub verify: bool,
    pub promises: bool,
    pub proven: bool,
    pub enable: BTreeSet<String>,
    pub disable: BTreeSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub enum CapabilityScope {
    #[default]
    None,
    All,
    Modules(Vec<String>),
}

impl CapabilityScope {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "true" => return Some(Self::All),
            "false" => return Some(Self::None),
            _ => {}
        }
        let mut rest = value.strip_prefix('[')?.strip_suffix(']')?;
        let mut modules = Vec::new();
        while !rest.trim().is_empty() {
            let (entry, next) = crate::toml_fields::split_outside_quotes(rest, ',');
            let module = crate::toml_fields::string_value(entry)?;
            if module
                .split("::")
                .any(|segment| syn::parse_str::<syn::Ident>(segment).is_err())
            {
                return None;
            }
            modules.push(module);
            rest = next.unwrap_or_default();
        }
        Some(if modules.is_empty() {
            Self::None
        } else {
            Self::Modules(modules)
        })
    }

    pub fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    pub fn is_all(&self) -> bool {
        matches!(self, Self::All)
    }

    pub fn matches_file(&self, rel_file: &str) -> bool {
        let modules = match self {
            Self::None => return false,
            Self::All => return true,
            Self::Modules(modules) => modules,
        };
        let parts = rel_file.split(['/', '\\']);
        if parts.clone().any(|part| matches!(part, "" | "." | "..")) {
            return false;
        }
        // Anchor at the source root so a sibling's nested module cannot inherit a grant.
        let mut source = parts.clone();
        if !source.any(|part| part == "src") {
            source = parts;
        }
        modules.iter().any(|module| {
            let mut path = source.clone().peekable();
            for segment in module.split("::") {
                let Some(part) = path.next() else {
                    return false;
                };
                if segment.is_empty() || segment.contains('.') {
                    return false;
                }
                if path.peek().is_none() {
                    if part.strip_suffix(".rs") != Some(segment) {
                        return false;
                    }
                } else if part != segment {
                    return false;
                }
            }
            true
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CrateMeta {
    pub hot: bool,
    pub hot_modules: Vec<String>,
    pub tcb: bool,
    pub allow_native: Vec<String>,
    pub allowed_deps: Option<Vec<String>>,
    pub allow_io: CapabilityScope,
    pub allow_ffi: CapabilityScope,
    pub invalid_grant: bool,
    pub enable: BTreeSet<String>,
    pub disable: BTreeSet<String>,
}

impl CrateMeta {
    pub fn is_tcb_crate(&self, safe_tier: bool) -> bool {
        self.tcb || (safe_tier && self.allow_ffi.is_none() && self.allow_io.is_none())
    }

    pub fn requires_forbid_unsafe(&self, safe_tier: bool) -> bool {
        self.tcb || (safe_tier && self.allow_ffi.is_none())
    }

    pub fn file_requires_tcb(&self, safe_tier: bool, rel_file: &str) -> bool {
        self.tcb || (safe_tier && !self.allow_ffi.matches_file(rel_file))
    }

    pub fn file_allows_io(&self, rel_file: &str) -> bool {
        !self.tcb && self.allow_io.matches_file(rel_file)
    }

    pub fn file_requires_sans_io(&self, safe_tier: bool, rel_file: &str) -> bool {
        self.tcb || (safe_tier && !self.file_allows_io(rel_file))
    }

    pub fn config_conflicts(&self, crate_name: &str) -> BTreeSet<String> {
        let mut keys = BTreeSet::new();
        if self.invalid_grant {
            keys.insert(format!("tcb {crate_name}::invalid_grant"));
        }
        if self.tcb && (!self.allow_io.is_none() || !self.allow_ffi.is_none()) {
            keys.insert(format!("tcb {crate_name}::conflicting_grants"));
        }
        keys
    }

    /// Returns true if `rel_file` falls under `hot = true` or a scoped `hot = ["mod"]` entry.
    pub fn file_is_hot(&self, rel_file: &str) -> bool {
        if self.hot {
            return true;
        }
        if self.hot_modules.is_empty() {
            return false;
        }
        let norm = rel_file.replace('\\', "/");
        self.hot_modules.iter().any(|m| {
            let m = m.trim_matches('/');
            norm.ends_with(&format!("/{m}.rs"))
                || norm.ends_with(&format!("/{m}/mod.rs"))
                || norm.contains(&format!("/src/{m}/"))
                || norm == format!("{m}.rs")
        })
    }
}

/// Parses `[workspace.metadata.carnage]` from a root `Cargo.toml`.
pub fn parse_workspace_tiers(cargo_toml: &str) -> WorkspaceTiers {
    let mut out = WorkspaceTiers::default();
    for (key, value) in crate::toml_fields::fields(cargo_toml, "workspace.metadata.carnage") {
        match key.as_str() {
            "profile" if crate::toml_fields::string_value(&value).as_deref() == Some("narrow") => {
                out.explicit = true;
                out.fast = true;
                out.safe = true;
                out.live = true;
                out.verify = true;
                out.promises = true;
                out.proven = true;
            }
            "packs" | "tiers" if value.starts_with('[') => {
                out.explicit = true;
                for tier in crate::toml_fields::strings(&value) {
                    match tier.as_str() {
                        "fast" => out.fast = true,
                        "safe" => out.safe = true,
                        "live" => out.live = true,
                        "promises" => {
                            out.promises = true;
                            out.live = true;
                        }
                        "verify" | "proven" => {
                            out.verify = true;
                            out.proven = true;
                        }
                        _ => {}
                    }
                }
            }
            "enable" | "enable_rules" if value.starts_with('[') => {
                out.enable.extend(crate::toml_fields::strings(&value));
            }
            "disable" | "disable_rules" if value.starts_with('[') => {
                out.disable.extend(crate::toml_fields::strings(&value));
            }
            _ => {}
        }
    }
    out
}

pub fn parse_crate_meta(cargo_toml: &str) -> CrateMeta {
    let mut meta = CrateMeta::default();
    for (key, value) in crate::toml_fields::fields(cargo_toml, "package.metadata.carnage") {
        match key.as_str() {
            "core" | "tcb" => meta.tcb |= value == "true",
            "allow_io" | "allow_ffi" => {
                let scope = CapabilityScope::parse(&value);
                meta.invalid_grant |= scope.is_none();
                if key == "allow_io" {
                    meta.allow_io = scope.unwrap_or_default();
                } else {
                    meta.allow_ffi = scope.unwrap_or_default();
                }
            }
            "hot" if value == "true" => meta.hot = true,
            "hot" if value.starts_with('[') => {
                meta.hot_modules = crate::toml_fields::strings(&value)
            }
            "allow_native" => meta.allow_native = crate::toml_fields::strings(&value),
            "allowed_deps" => meta.allowed_deps = Some(crate::toml_fields::strings(&value)),
            "enable" | "enable_rules" if value.starts_with('[') => {
                meta.enable.extend(crate::toml_fields::strings(&value));
            }
            "disable" | "disable_rules" if value.starts_with('[') => {
                meta.disable.extend(crate::toml_fields::strings(&value));
            }
            _ => {}
        }
    }
    meta
}
