use std::collections::HashMap;

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, Value, types};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Linkage, Module};
use syn::{BinOp, Block, Expr, FnArg, ItemFn, Lit, Pat, ReturnType, Stmt, Type, UnOp};

/// Cached compiled native function entry in the Cranelift per-function cache.
#[derive(Debug, Clone)]
pub struct CachedFn {
    pub ptr: usize,
}

#[derive(Debug, Clone)]
pub struct CompileOutcome {
    pub entry: CachedFn,
    #[cfg(test)]
    pub cache_hit: bool,
}

/// Resident per-function memoized Cranelift JIT codegen cache.
pub struct CraneliftCache {
    module: JITModule,
    fb_ctx: FunctionBuilderContext,
    /// Keyed by `(qualified_fn_name, body_hash)`.
    entries: HashMap<(String, String), CachedFn>,
    pub hits: u64,
    pub misses: u64,
    symbol_seq: u64,
}

impl CraneliftCache {
    pub fn new() -> Result<Self, String> {
        let mut flag_builder = settings::builder();
        flag_builder
            .set("use_colocated_libcalls", "false")
            .map_err(|e| format!("cranelift flag: {e}"))?;
        flag_builder
            .set("is_pic", "false")
            .map_err(|e| format!("cranelift flag: {e}"))?;
        let isa_builder = cranelift_native::builder().map_err(|e| format!("host isa: {e}"))?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|e| format!("finish isa: {e}"))?;
        let builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());
        let module = JITModule::new(builder);

        Ok(Self {
            module,
            fb_ctx: FunctionBuilderContext::new(),
            entries: HashMap::new(),
            hits: 0,
            misses: 0,
            symbol_seq: 0,
        })
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Compile or fetch from memoized cache a private Rust function whose signature is `(i64, ...) -> i64`.
    pub fn compile_or_get(
        &mut self,
        qual_name: &str,
        body_hash: &str,
        item_fn: &ItemFn,
    ) -> Result<CompileOutcome, String> {
        let key = (qual_name.to_string(), body_hash.to_string());
        if let Some(entry) = self.entries.get(&key).cloned() {
            self.hits += 1;
            return Ok(CompileOutcome {
                entry,
                #[cfg(test)]
                cache_hit: true,
            });
        }

        let (param_names, arity) = extract_i64_signature(item_fn)?;

        let mut ctx = self.module.make_context();
        for _ in 0..arity {
            ctx.func.signature.params.push(AbiParam::new(types::I64));
        }
        ctx.func.signature.returns.push(AbiParam::new(types::I64));

        {
            let mut builder = FunctionBuilder::new(&mut ctx.func, &mut self.fb_ctx);
            let entry_block = builder.create_block();
            builder.append_block_params_for_function_params(entry_block);
            builder.switch_to_block(entry_block);
            builder.seal_block(entry_block);

            let mut vars: HashMap<String, Variable> = HashMap::new();
            let mut next_var = 0u32;
            for (idx, pname) in param_names.iter().enumerate() {
                let var = Variable::from_u32(next_var);
                next_var += 1;
                builder.declare_var(var, types::I64);
                let val = builder.block_params(entry_block)[idx];
                builder.def_var(var, val);
                vars.insert(pname.clone(), var);
            }

            let ret_val = {
                let mut lowerer = Lowerer {
                    builder: &mut builder,
                    vars: &mut vars,
                    next_var: &mut next_var,
                };
                lowerer.lower_block(&item_fn.block)?
            };
            builder.ins().return_(&[ret_val]);
            builder.finalize();
        }

        self.symbol_seq += 1;
        let sym_name = format!("brs_clif_{}_{}", sanitize_sym(qual_name), self.symbol_seq);
        let id = self
            .module
            .declare_function(&sym_name, Linkage::Local, &ctx.func.signature)
            .map_err(|e| format!("declare cranelift fn: {e}"))?;
        self.module
            .define_function(id, &mut ctx)
            .map_err(|e| format!("define cranelift fn: {e}"))?;
        self.module.clear_context(&mut ctx);
        self.module
            .finalize_definitions()
            .map_err(|e| format!("finalize cranelift fn: {e}"))?;

        let ptr = self.module.get_finalized_function(id) as usize;

        let entry = CachedFn { ptr };
        self.misses += 1;
        self.entries.insert(key, entry.clone());

        Ok(CompileOutcome {
            entry,
            #[cfg(test)]
            cache_hit: false,
        })
    }

    /// Invoke a compiled 1-arg `fn(i64) -> i64` natively.
    #[cfg(test)]
    pub unsafe fn call_i64_1(ptr: usize, a: i64) -> i64 {
        let f: extern "C" fn(i64) -> i64 = unsafe { std::mem::transmute(ptr) };
        f(a)
    }

    /// Invoke a compiled 2-arg `fn(i64, i64) -> i64` natively.
    #[cfg(test)]
    pub unsafe fn call_i64_2(ptr: usize, a: i64, b: i64) -> i64 {
        let f: extern "C" fn(i64, i64) -> i64 = unsafe { std::mem::transmute(ptr) };
        f(a, b)
    }
}

fn sanitize_sym(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

fn is_i64_type(ty: &Type) -> bool {
    if let Type::Path(tp) = ty {
        tp.path.is_ident("i64")
    } else {
        false
    }
}

fn extract_i64_signature(item_fn: &ItemFn) -> Result<(Vec<String>, usize), String> {
    match &item_fn.sig.output {
        ReturnType::Type(_, ty) if is_i64_type(ty) => {}
        _ => return Err("cranelift fast-path requires `-> i64` return type".into()),
    }
    let mut names = Vec::new();
    for input in &item_fn.sig.inputs {
        match input {
            FnArg::Typed(pat_ty) if is_i64_type(&pat_ty.ty) => {
                if let Pat::Ident(pi) = pat_ty.pat.as_ref() {
                    names.push(pi.ident.to_string());
                } else {
                    return Err("cranelift fast-path requires simple ident params".into());
                }
            }
            _ => return Err("cranelift fast-path requires i64 params".into()),
        }
    }
    let n = names.len();
    Ok((names, n))
}

struct Lowerer<'a, 'b> {
    builder: &'a mut FunctionBuilder<'b>,
    vars: &'a mut HashMap<String, Variable>,
    next_var: &'a mut u32,
}

impl<'a, 'b> Lowerer<'a, 'b> {
    fn lower_block(&mut self, block: &Block) -> Result<Value, String> {
        let mut last = None;
        for stmt in &block.stmts {
            match stmt {
                Stmt::Local(local) => {
                    let ident = match &local.pat {
                        Pat::Ident(pi) => pi.ident.to_string(),
                        Pat::Type(pt) => match pt.pat.as_ref() {
                            Pat::Ident(pi) => pi.ident.to_string(),
                            _ => return Err("unsupported let pattern".into()),
                        },
                        _ => return Err("unsupported let pattern".into()),
                    };
                    let init = local
                        .init
                        .as_ref()
                        .ok_or_else(|| "uninitialized let unsupported".to_string())?;
                    let val = self.lower_expr(&init.expr)?;
                    let var = Variable::from_u32(*self.next_var);
                    *self.next_var += 1;
                    self.builder.declare_var(var, types::I64);
                    self.builder.def_var(var, val);
                    self.vars.insert(ident, var);
                }
                Stmt::Expr(expr, semi) => {
                    let v = self.lower_expr(expr)?;
                    if semi.is_none() {
                        last = Some(v);
                    }
                }
                _ => return Err("unsupported statement in cranelift fast-path".into()),
            }
        }
        last.ok_or_else(|| "block must yield an i64 value".into())
    }

    fn lower_expr(&mut self, expr: &Expr) -> Result<Value, String> {
        match expr {
            Expr::Lit(el) => match &el.lit {
                Lit::Int(li) => {
                    let v: i64 = li.base10_parse().map_err(|e| format!("int lit: {e}"))?;
                    Ok(self.builder.ins().iconst(types::I64, v))
                }
                _ => Err("only integer literals supported".into()),
            },
            Expr::Path(ep) => {
                if let Some(ident) = ep.path.get_ident() {
                    let name = ident.to_string();
                    let var = *self
                        .vars
                        .get(&name)
                        .ok_or_else(|| format!("unknown var: {name}"))?;
                    Ok(self.builder.use_var(var))
                } else {
                    Err("complex path unsupported".into())
                }
            }
            Expr::Paren(ep) => self.lower_expr(&ep.expr),
            Expr::Unary(eu) => {
                let v = self.lower_expr(&eu.expr)?;
                match eu.op {
                    UnOp::Neg(_) => Ok(self.builder.ins().ineg(v)),
                    _ => Err("unsupported unary op".into()),
                }
            }
            Expr::Binary(eb) => {
                let lhs = self.lower_expr(&eb.left)?;
                let rhs = self.lower_expr(&eb.right)?;
                match eb.op {
                    BinOp::Add(_) => Ok(self.builder.ins().iadd(lhs, rhs)),
                    BinOp::Sub(_) => Ok(self.builder.ins().isub(lhs, rhs)),
                    BinOp::Mul(_) => Ok(self.builder.ins().imul(lhs, rhs)),
                    BinOp::Div(_) => Ok(self.builder.ins().sdiv(lhs, rhs)),
                    BinOp::Rem(_) => Ok(self.builder.ins().srem(lhs, rhs)),
                    BinOp::BitXor(_) => Ok(self.builder.ins().bxor(lhs, rhs)),
                    BinOp::BitAnd(_) => Ok(self.builder.ins().band(lhs, rhs)),
                    BinOp::BitOr(_) => Ok(self.builder.ins().bor(lhs, rhs)),
                    _ => Err("unsupported binary op".into()),
                }
            }
            Expr::MethodCall(mc) => {
                let recv = self.lower_expr(&mc.receiver)?;
                let method = mc.method.to_string();
                if mc.args.len() != 1 {
                    return Err(format!("unsupported method arity: {method}"));
                }
                let arg = self.lower_expr(&mc.args[0])?;
                match method.as_str() {
                    "wrapping_add" => Ok(self.builder.ins().iadd(recv, arg)),
                    "wrapping_sub" => Ok(self.builder.ins().isub(recv, arg)),
                    "wrapping_mul" | "saturating_mul" => Ok(self.builder.ins().imul(recv, arg)),
                    "max" => Ok(self.builder.ins().smax(recv, arg)),
                    "min" => Ok(self.builder.ins().smin(recv, arg)),
                    other => Err(format!("unsupported method: {other}")),
                }
            }
            Expr::If(eif) => {
                let cond_val = self.lower_cond(&eif.cond)?;
                let then_blk = self.builder.create_block();
                let else_blk = self.builder.create_block();
                let merge_blk = self.builder.create_block();
                self.builder.append_block_param(merge_blk, types::I64);

                self.builder
                    .ins()
                    .brif(cond_val, then_blk, &[], else_blk, &[]);

                self.builder.switch_to_block(then_blk);
                self.builder.seal_block(then_blk);
                let then_v = self.lower_block(&eif.then_branch)?;
                self.builder.ins().jump(merge_blk, &[then_v]);

                self.builder.switch_to_block(else_blk);
                self.builder.seal_block(else_blk);
                let else_v = match &eif.else_branch {
                    Some((_, eb)) => self.lower_expr(eb)?,
                    None => return Err("if without else unsupported".into()),
                };
                self.builder.ins().jump(merge_blk, &[else_v]);

                self.builder.switch_to_block(merge_blk);
                self.builder.seal_block(merge_blk);
                Ok(self.builder.block_params(merge_blk)[0])
            }
            Expr::Block(eb) => self.lower_block(&eb.block),
            _ => Err("unsupported expression in cranelift fast-path".into()),
        }
    }

    fn lower_cond(&mut self, expr: &Expr) -> Result<Value, String> {
        match expr {
            Expr::Binary(eb) => {
                let lhs = self.lower_expr(&eb.left)?;
                let rhs = self.lower_expr(&eb.right)?;
                let cc = match eb.op {
                    BinOp::Lt(_) => IntCC::SignedLessThan,
                    BinOp::Le(_) => IntCC::SignedLessThanOrEqual,
                    BinOp::Gt(_) => IntCC::SignedGreaterThan,
                    BinOp::Ge(_) => IntCC::SignedGreaterThanOrEqual,
                    BinOp::Eq(_) => IntCC::Equal,
                    BinOp::Ne(_) => IntCC::NotEqual,
                    _ => return Err("unsupported condition op".into()),
                };
                Ok(self.builder.ins().icmp(cc, lhs, rhs))
            }
            _ => Err("unsupported condition expression".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_and_executes_compute_score_inner_and_caches() {
        let mut cache = CraneliftCache::new().unwrap();
        let src = r#"
            fn compute_score_inner(x: i64, y: i64) -> i64 {
                let base = x.wrapping_mul(3).wrapping_add(y.wrapping_mul(2));
                base.wrapping_add(1)
            }
        "#;
        let item_fn: ItemFn = syn::parse_str(src).unwrap();
        let out1 = cache
            .compile_or_get("bench_core::compute_score_inner", "hash_v1", &item_fn)
            .unwrap();
        assert!(!out1.cache_hit);
        let val1 = unsafe { CraneliftCache::call_i64_2(out1.entry.ptr, 10, 5) };
        assert_eq!(val1, 41);

        // Second call with same body hash MUST be a cache hit!
        let out2 = cache
            .compile_or_get("bench_core::compute_score_inner", "hash_v1", &item_fn)
            .unwrap();
        assert!(out2.cache_hit);
        assert_eq!(out2.entry.ptr, out1.entry.ptr);

        // Edited body compiles to new native code with updated result!
        let src2 = r#"
            fn compute_score_inner(x: i64, y: i64) -> i64 {
                let base = x.wrapping_mul(3).wrapping_add(y.wrapping_mul(2));
                base.wrapping_add(10)
            }
        "#;
        let item_fn2: ItemFn = syn::parse_str(src2).unwrap();
        let out3 = cache
            .compile_or_get("bench_core::compute_score_inner", "hash_v2", &item_fn2)
            .unwrap();
        assert!(!out3.cache_hit);
        let val3 = unsafe { CraneliftCache::call_i64_2(out3.entry.ptr, 10, 5) };
        assert_eq!(val3, 50);
    }

    #[test]
    fn compiles_branching_normalize_weight() {
        let mut cache = CraneliftCache::new().unwrap();
        let src = r#"
            fn normalize_weight(raw: i64) -> i64 {
                if raw < 0 {
                    0
                } else if raw > 10_000 {
                    10_000
                } else {
                    raw
                }
            }
        "#;
        let item_fn: ItemFn = syn::parse_str(src).unwrap();
        let out = cache
            .compile_or_get("bench_core::normalize_weight", "h1", &item_fn)
            .unwrap();
        assert_eq!(unsafe { CraneliftCache::call_i64_1(out.entry.ptr, -5) }, 0);
        assert_eq!(unsafe { CraneliftCache::call_i64_1(out.entry.ptr, 42) }, 42);
        assert_eq!(unsafe { CraneliftCache::call_i64_1(out.entry.ptr, 99999) }, 10_000);
    }
}
