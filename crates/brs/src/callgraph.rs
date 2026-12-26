use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use serde::{Deserialize, Serialize};
use syn::visit::Visit;
use syn::{ExprCall, ExprMethodCall, Item, ItemFn, ItemImpl, ItemMod};

use crate::workspace::WorkspaceState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestEntry {
    pub crate_name: String,
    pub test_name: String,
    pub qualified: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallGraph {
    /// callee bare name -> set of caller qualified names
    pub reverse_edges: BTreeMap<String, BTreeSet<String>>,
    /// All discovered `#[test]` functions across the workspace
    pub tests: Vec<TestEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImpactPlan {
    pub impacted_tests: Vec<TestEntry>,
    pub skipped_tests: Vec<TestEntry>,
}

struct CalleeCollector {
    callees: BTreeSet<String>,
}

impl<'ast> Visit<'ast> for CalleeCollector {
    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        if let syn::Expr::Path(ep) = node.func.as_ref() {
            if let Some(seg) = ep.path.segments.last() {
                self.callees.insert(seg.ident.to_string());
            }
        }
        syn::visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        self.callees.insert(node.method.to_string());
        syn::visit::visit_expr_method_call(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        collect_idents_from_tokens(node.tokens.clone(), &mut self.callees);
        syn::visit::visit_macro(self, node);
    }
}

fn collect_idents_from_tokens(stream: proc_macro2::TokenStream, out: &mut BTreeSet<String>) {
    for tt in stream {
        match tt {
            proc_macro2::TokenTree::Ident(id) => {
                out.insert(id.to_string());
            }
            proc_macro2::TokenTree::Group(g) => {
                collect_idents_from_tokens(g.stream(), out);
            }
            _ => {}
        }
    }
}

fn is_test_fn(f: &ItemFn) -> bool {
    f.attrs.iter().any(|a| {
        a.path().is_ident("test")
            || a.path()
                .segments
                .last()
                .map(|s| s.ident == "test")
                .unwrap_or(false)
    })
}

fn collect_items(
    crate_name: &str,
    items: &[Item],
    mod_prefix: &str,
    reverse_edges: &mut BTreeMap<String, BTreeSet<String>>,
    tests: &mut Vec<TestEntry>,
) {
    for item in items {
        match item {
            Item::Fn(f) => {
                let name = f.sig.ident.to_string();
                let qual = if mod_prefix.is_empty() {
                    format!("{crate_name}::{name}")
                } else {
                    format!("{crate_name}::{mod_prefix}::{name}")
                };
                let mut col = CalleeCollector {
                    callees: BTreeSet::new(),
                };
                col.visit_block(&f.block);
                for callee in col.callees {
                    reverse_edges.entry(callee).or_default().insert(qual.clone());
                }
                if is_test_fn(f) {
                    let test_name = if mod_prefix.is_empty() {
                        name
                    } else {
                        format!("{mod_prefix}::{name}")
                    };
                    tests.push(TestEntry {
                        crate_name: crate_name.to_string(),
                        test_name,
                        qualified: qual,
                    });
                }
            }
            Item::Impl(ItemImpl { items: impl_items, .. }) => {
                for ii in impl_items {
                    if let syn::ImplItem::Fn(m) = ii {
                        let name = m.sig.ident.to_string();
                        let qual = format!("{crate_name}::{name}");
                        let mut col = CalleeCollector {
                            callees: BTreeSet::new(),
                        };
                        col.visit_block(&m.block);
                        for callee in col.callees {
                            reverse_edges.entry(callee).or_default().insert(qual.clone());
                        }
                    }
                }
            }
            Item::Mod(ItemMod { ident, content: Some((_, sub)), .. }) => {
                let next = if mod_prefix.is_empty() {
                    ident.to_string()
                } else {
                    format!("{mod_prefix}::{ident}")
                };
                collect_items(crate_name, sub, &next, reverse_edges, tests);
            }
            _ => {}
        }
    }
}

impl CallGraph {
    pub fn build(state: &WorkspaceState) -> Self {
        let mut reverse_edges = BTreeMap::new();
        let mut tests = Vec::new();
        for (path, crate_name) in &state.file_to_crate {
            if let Ok(src) = fs::read_to_string(path) {
                if let Ok(file) = syn::parse_file(&src) {
                    collect_items(crate_name, &file.items, "", &mut reverse_edges, &mut tests);
                }
            }
        }
        tests.sort_by(|a, b| a.qualified.cmp(&b.qualified));
        Self {
            reverse_edges,
            tests,
        }
    }

    /// Compute the exact set of tests reachable from `changed_fns` (bare or qualified names).
    pub fn impacted_tests(&self, changed_fns: &[String]) -> ImpactPlan {
        let mut reachable = BTreeSet::new();
        let mut queue = VecDeque::new();

        for f in changed_fns {
            let bare = f.rsplit("::").next().unwrap_or(f).to_string();
            if reachable.insert(bare.clone()) {
                queue.push_back(bare);
            }
            if reachable.insert(f.clone()) {
                queue.push_back(f.clone());
            }
        }

        while let Some(sym) = queue.pop_front() {
            let bare = sym.rsplit("::").next().unwrap_or(&sym);
            if let Some(callers) = self.reverse_edges.get(bare) {
                for caller in callers {
                    if reachable.insert(caller.clone()) {
                        queue.push_back(caller.clone());
                    }
                }
            }
        }

        let mut impacted_tests = Vec::new();
        let mut skipped_tests = Vec::new();
        for t in &self.tests {
            if reachable.contains(&t.qualified) {
                impacted_tests.push(t.clone());
            } else {
                skipped_tests.push(t.clone());
            }
        }
        ImpactPlan {
            impacted_tests,
            skipped_tests,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn bench_ws_callgraph_scopes_compute_score_inner() {
        let ws = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/bench-ws");
        if !ws.exists() {
            return;
        }
        let state = WorkspaceState::discover(&ws).unwrap();
        let cg = CallGraph::build(&state);
        let plan = cg.impacted_tests(&["bench-core::compute_score_inner".into()]);
        let imp_names: BTreeSet<&str> = plan.impacted_tests.iter().map(|t| t.test_name.as_str()).collect();
        let skip_names: BTreeSet<&str> = plan.skipped_tests.iter().map(|t| t.test_name.as_str()).collect();

        assert!(imp_names.contains("tests::test_compute_score_basic"));
        assert!(imp_names.contains("tests::test_engine_quick_score"));
        assert!(imp_names.contains("tests::test_handle_request"));
        assert!(imp_names.contains("tests::test_run_sample"));

        // Unrelated tests MUST be skipped!
        assert!(skip_names.contains("tests::test_format_label_unrelated"));
        assert!(skip_names.contains("tests::test_const_and_rpit"));
        assert!(skip_names.contains("tests::test_render_rows_unrelated"));
    }
}
