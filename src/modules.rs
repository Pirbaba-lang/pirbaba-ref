//! Module splicing (LANGUAGE.md section 6): `mod name;` /
//! `use name;` / `use std::vec;` are splice imports. The imported
//! file's items merge into one global item stream; names are global,
//! there is no module namespace in the type system.
//!
//! Reference model:
//! - Search order per importing file: importing dir, importing
//!   dir/std, cwd/std, importing dir/../std (then
//!   `vendor/<name>/src/lib.prr` for a single-segment name).
//!   Nested imports resolve relative to the importing file.
//! - Deduplicated by canonical path; cycles splice each file once
//!   (cycle-safe, as the product specifies — a cycle is detected
//!   and cut, not an error). Depth <= 16, distinct files <= 256,
//!   each spliced module <= 1 MiB (spec limits).
//! - `use std;` / `use std::...;` resolve to the reference's stub
//!   std surface (checker builtins), never to the product std tree:
//!   splicing real std would make the oracle a second product.
//! - Renaming: `use helper as h;` binds namespace alias `h`
//!   (`h::name` resolves to the spliced global `name`; a bare `h`
//!   is a checker error). `use helper::item as x;` and
//!   `use item as x;` (already-spliced item) rename `item` to `x`
//!   by AST rewriting after the whole splice. Duplicate or reserved
//!   aliases, and an alias colliding with a declared item, are
//!   errors. Known limit: the rename rewrite is scope-blind (a local
//!   shadowing the renamed item inside a body is rewritten too), and
//!   references using the original name are rewritten as well, so
//!   both spellings end up accepted where the product's textual
//!   substitution may accept only the alias.
//! - Name collisions between spliced files are diagnosed by the
//!   checker as duplicate declarations. The product instead
//!   resolves collisions by shadowing order (newest wins); the
//!   reference is deliberately stricter here so collisions surface
//!   as divergences to classify, not silent shadowing.
//! - Diagnostics inside a spliced file carry that file's line; the
//!   checker does not yet attach per-item file origins, so checker
//!   errors after splicing name the entry file in the CLI prefix.
//!   Parse and missing-module errors do name the module file.

use crate::ast::*;
use crate::lexer::Diag;
use std::path::{Path, PathBuf};

const MAX_MODULE_DEPTH: usize = 16;
const MAX_MODULE_FILES: usize = 256;
const MAX_MODULE_BYTES: usize = 1024 * 1024;

struct Loader {
    prog: Program,
    errors: Vec<Diag>,
    visited: Vec<PathBuf>,
    bound_aliases: Vec<String>,
    renames: Vec<(String, String)>,
}

/// Load and splice the program rooted at `entry`.
pub fn load_file(entry: &Path) -> Result<Program, Vec<Diag>> {
    let src = match std::fs::read_to_string(entry) {
        Ok(s) => s,
        Err(e) => {
            return Err(vec![Diag::new(
                0,
                1,
                format!("cannot read {}: {e}", entry.display()),
            )])
        }
    };
    let base_dir = entry.parent().map(|p| p.to_path_buf());
    let mut loader = Loader::new();
    if let Ok(canon) = std::fs::canonicalize(entry) {
        loader.visited.push(canon);
    }
    loader.splice_source(&src, base_dir.as_deref(), &entry.display().to_string(), 0);
    loader.finish()
}

/// Load and splice source text. Without a base directory, non-std
/// imports cannot be resolved and are diagnosed (use `load_file`).
pub fn load_source(src: &str, base_dir: Option<&Path>) -> Result<Program, Vec<Diag>> {
    let mut loader = Loader::new();
    loader.splice_source(src, base_dir, "<source>", 0);
    loader.finish()
}

impl Loader {
    fn new() -> Self {
        crate::parser::clear_macro_defs();
        Loader {
            prog: Program::default(),
            errors: Vec::new(),
            visited: Vec::new(),
            bound_aliases: Vec::new(),
            renames: Vec::new(),
        }
    }

    fn finish(mut self) -> Result<Program, Vec<Diag>> {
        let renames = std::mem::take(&mut self.renames);
        for (from, to) in &renames {
            rename_in_program(&mut self.prog, from, to);
        }
        // An alias colliding with a declared item is an error.
        let item_names: Vec<String> = self
            .prog
            .fns
            .iter()
            .map(|f| f.name.clone())
            .chain(self.prog.structs.iter().map(|s| s.name.clone()))
            .chain(self.prog.enums.iter().map(|e| e.name.clone()))
            .chain(self.prog.traits.iter().map(|t| t.name.clone()))
            .collect();
        for (alias, _) in &self.prog.namespace_aliases {
            if item_names.contains(alias) {
                self.errors.push(Diag::new(
                    0,
                    1,
                    format!("namespace alias `{alias}` collides with a declared item"),
                ));
            }
        }
        if self.errors.is_empty() {
            Ok(self.prog)
        } else {
            Err(self.errors)
        }
    }

    fn splice_source(&mut self, src: &str, dir: Option<&Path>, origin: &str, depth: usize) {
        let parsed = match crate::parser::parse_source_in_splice(src) {
            Ok(p) => p,
            Err(mut d) => {
                d.msg = format!("{origin}: {}", d.msg);
                self.errors.push(d);
                return;
            }
        };
        self.splice_program(parsed, dir, depth);
    }

    fn splice_program(&mut self, parsed: Program, dir: Option<&Path>, depth: usize) {
        for use_decl in &parsed.uses {
            self.splice_use(use_decl, dir, depth);
        }
        self.prog.fns.extend(parsed.fns);
        self.prog.structs.extend(parsed.structs);
        self.prog.enums.extend(parsed.enums);
        self.prog.traits.extend(parsed.traits);
        self.prog.impls.extend(parsed.impls);
        self.prog.consts.extend(parsed.consts);
        self.prog.aliases.extend(parsed.aliases);
        self.prog.uses.extend(parsed.uses);
        self.prog.macros.extend(parsed.macros);
        self.prog.namespace_aliases.extend(parsed.namespace_aliases);
    }

    fn splice_use(&mut self, use_decl: &UseDecl, dir: Option<&Path>, depth: usize) {
        let path = &use_decl.path;
        if path.is_empty() {
            return;
        }
        // std resolves to the stub surface, never the product tree.
        if path[0] == "std" {
            if let Some(alias) = &use_decl.alias {
                self.bind_namespace_alias(alias, "std", use_decl.line);
            }
            return;
        }
        let glob = path.last().map(|s| s.as_str()) == Some("*");
        let segments: Vec<String> = if glob {
            path[..path.len() - 1].to_vec()
        } else {
            path.clone()
        };
        if segments.is_empty() {
            self.errors.push(Diag::new(
                use_decl.line,
                1,
                "empty module path in use".to_string(),
            ));
            return;
        }
        // Full path as a file first; with an alias (or a multi-segment
        // path) fall back to prefix file + item rename.
        if let Some(file) = self.resolve_module(&segments, dir) {
            self.splice_file(&file, use_decl.line, depth);
            if let Some(alias) = &use_decl.alias {
                let module = segments.last().cloned().unwrap_or_default();
                self.bind_namespace_alias(alias, &module, use_decl.line);
            }
            return;
        }
        if segments.len() >= 2 {
            let item = segments[segments.len() - 1].clone();
            let prefix = segments[..segments.len() - 1].to_vec();
            if prefix[0] == "std" {
                return;
            }
            if let Some(file) = self.resolve_module(&prefix, dir) {
                self.splice_file(&file, use_decl.line, depth);
                if let Some(alias) = &use_decl.alias {
                    self.bind_rename(&item, alias, use_decl.line);
                }
                return;
            }
        }
        // `use item as x;` renaming an already-spliced name.
        if segments.len() == 1 {
            if let Some(alias) = &use_decl.alias {
                if self.item_exists(&segments[0]) {
                    let item = segments[0].clone();
                    self.bind_rename(&item, alias, use_decl.line);
                    return;
                }
            }
        }
        let hint = if dir.is_none() {
            " (source text has no base directory; load from a file to splice modules)"
        } else {
            ""
        };
        self.errors.push(Diag::new(
            use_decl.line,
            1,
            format!("missing module `{}`{hint}", segments.join("::")),
        ));
    }

    fn item_exists(&self, name: &str) -> bool {
        self.prog.fns.iter().any(|f| f.name == name)
            || self.prog.structs.iter().any(|s| s.name == name)
            || self.prog.enums.iter().any(|e| e.name == name)
            || self.prog.traits.iter().any(|t| t.name == name)
            || self.prog.consts.iter().any(|(n, _, _)| n == name)
            || self.prog.aliases.iter().any(|(n, _)| n == name)
    }

    fn check_alias(&mut self, alias: &str, line: usize) -> bool {
        if crate::lexer::is_reserved(alias) {
            self.errors.push(Diag::new(
                line,
                1,
                format!("reserved word `{alias}` cannot be used as a use alias"),
            ));
            return false;
        }
        if self.bound_aliases.iter().any(|a| a == alias) {
            self.errors
                .push(Diag::new(line, 1, format!("duplicate use alias `{alias}`")));
            return false;
        }
        self.bound_aliases.push(alias.to_string());
        true
    }

    fn bind_namespace_alias(&mut self, alias: &str, module: &str, line: usize) {
        if self.check_alias(alias, line) {
            self.prog
                .namespace_aliases
                .push((alias.to_string(), module.to_string()));
        }
    }

    fn bind_rename(&mut self, item: &str, alias: &str, line: usize) {
        if !self.item_exists(item) {
            self.errors.push(Diag::new(
                line,
                1,
                format!("cannot rename `{item}`: no such spliced item"),
            ));
            return;
        }
        if self.check_alias(alias, line) {
            self.renames.push((item.to_string(), alias.to_string()));
        }
    }

    fn resolve_module(&self, segments: &[String], dir: Option<&Path>) -> Option<PathBuf> {
        let dir = dir?;
        let rel: PathBuf = segments.iter().collect();
        let mut roots: Vec<PathBuf> = vec![
            dir.to_path_buf(),
            dir.join("std"),
            PathBuf::from("std"),
            dir.join("..").join("std"),
        ];
        // cwd/std as an absolute root when cwd is available.
        if let Ok(cwd) = std::env::current_dir() {
            roots[2] = cwd.join("std");
        }
        for root in &roots {
            let candidate = root.join(&rel).with_extension("prr");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        if segments.len() == 1 {
            let candidate = dir
                .join("vendor")
                .join(&segments[0])
                .join("src")
                .join("lib.prr");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        None
    }

    fn splice_file(&mut self, file: &Path, line: usize, depth: usize) {
        if depth + 1 > MAX_MODULE_DEPTH {
            self.errors.push(Diag::new(
                line,
                1,
                format!("module splice depth exceeds {MAX_MODULE_DEPTH}"),
            ));
            return;
        }
        let canon = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
        if self.visited.contains(&canon) {
            // Dedup, including cycles: each file splices once.
            return;
        }
        if self.visited.len() >= MAX_MODULE_FILES {
            self.errors.push(Diag::new(
                line,
                1,
                format!("distinct module files exceed {MAX_MODULE_FILES}"),
            ));
            return;
        }
        // Mark before recursing so import cycles terminate.
        self.visited.push(canon);
        let src = match std::fs::read_to_string(file) {
            Ok(s) => s,
            Err(e) => {
                self.errors.push(Diag::new(
                    line,
                    1,
                    format!("cannot read module {}: {e}", file.display()),
                ));
                return;
            }
        };
        if src.len() > MAX_MODULE_BYTES {
            self.errors.push(Diag::new(
                line,
                1,
                format!("spliced module {} exceeds 1 MiB", file.display()),
            ));
            return;
        }
        let dir = file.parent().map(|p| p.to_path_buf());
        self.splice_source(&src, dir.as_deref(), &file.display().to_string(), depth + 1);
    }
}

/// AST rename for `use helper::item as x;`: declaration and every
/// reference. Method/field names and binding names are untouched.
fn rename_in_program(prog: &mut Program, from: &str, to: &str) {
    for f in &mut prog.fns {
        rename_fn(f, from, to);
    }
    for s in &mut prog.structs {
        if s.name == from {
            s.name = to.to_string();
        }
        for (_, ty) in &mut s.fields {
            rename_type(ty, from, to);
        }
    }
    for e in &mut prog.enums {
        if e.name == from {
            e.name = to.to_string();
        }
        for (_, payload) in &mut e.variants {
            if let Some(ty) = payload {
                rename_type(ty, from, to);
            }
        }
    }
    for t in &mut prog.traits {
        if t.name == from {
            t.name = to.to_string();
        }
        for sup in &mut t.supertraits {
            if sup == from {
                *sup = to.to_string();
            }
        }
        for m in &mut t.methods {
            rename_fn(m, from, to);
        }
    }
    for im in &mut prog.impls {
        if let Some(trait_name) = &mut im.trait_name {
            if trait_name == from {
                *trait_name = to.to_string();
            }
        }
        if im.type_name == from {
            im.type_name = to.to_string();
        }
        for m in &mut im.methods {
            rename_fn(m, from, to);
        }
    }
    for (name, ty, value) in &mut prog.consts {
        if name == from {
            *name = to.to_string();
        }
        rename_type(ty, from, to);
        rename_expr(value, from, to);
    }
    for (name, ty) in &mut prog.aliases {
        if name == from {
            *name = to.to_string();
        }
        rename_type(ty, from, to);
    }
}

fn rename_fn(f: &mut FnDecl, from: &str, to: &str) {
    if f.name == from {
        f.name = to.to_string();
    }
    for p in &mut f.params {
        rename_type(&mut p.ty, from, to);
    }
    rename_type(&mut f.ret, from, to);
    if let Some(body) = &mut f.body {
        for stmt in body {
            rename_stmt(stmt, from, to);
        }
    }
}

fn rename_type(ty: &mut Type, from: &str, to: &str) {
    match ty {
        Type::Named(name, args) => {
            if name == from {
                *name = to.to_string();
            } else {
                let prefix = format!("{from}::");
                if let Some(rest) = name.strip_prefix(prefix.as_str()) {
                    let renamed = format!("{to}::{rest}");
                    *name = renamed;
                }
            }
            for arg in args {
                rename_type(arg, from, to);
            }
        }
        Type::Dyn(name) => {
            if name == from {
                *name = to.to_string();
            }
        }
        Type::Ref(inner, _)
        | Type::Slice(inner, _)
        | Type::Array(inner, _)
        | Type::Ptr(inner, _) => rename_type(inner, from, to),
        Type::Tuple(ts) => {
            for t in ts {
                rename_type(t, from, to);
            }
        }
        Type::Fn(params, ret) => {
            for p in params {
                rename_type(p, from, to);
            }
            rename_type(ret, from, to);
        }
        Type::Unit | Type::Unknown => {}
    }
}

fn rename_pattern(pat: &mut Pattern, from: &str, to: &str) {
    match pat {
        Pattern::Ctor(name, subs) => {
            if name == from {
                *name = to.to_string();
            } else {
                let prefix = format!("{from}::");
                if let Some(rest) = name.strip_prefix(prefix.as_str()) {
                    let renamed = format!("{to}::{rest}");
                    *name = renamed;
                }
            }
            for sub in subs {
                rename_pattern(sub, from, to);
            }
        }
        Pattern::Tuple(subs) => {
            for sub in subs {
                rename_pattern(sub, from, to);
            }
        }
        Pattern::Literal(e) => rename_expr(e, from, to),
        Pattern::Wildcard | Pattern::Binding(_, _) => {}
    }
}

fn rename_stmt(stmt: &mut Stmt, from: &str, to: &str) {
    match stmt {
        Stmt::Let {
            pat,
            ty,
            init,
            else_block,
            ..
        } => {
            rename_pattern(pat, from, to);
            if let Some(t) = ty {
                rename_type(t, from, to);
            }
            if let Some(e) = init {
                rename_expr(e, from, to);
            }
            if let Some(block) = else_block {
                for s in block {
                    rename_stmt(s, from, to);
                }
            }
        }
        Stmt::Assign { target, value, .. } => {
            rename_expr(target, from, to);
            rename_expr(value, from, to);
        }
        Stmt::Expr(e) | Stmt::Defer(e) => rename_expr(e, from, to),
        Stmt::Return(value, _) => {
            if let Some(e) = value {
                rename_expr(e, from, to);
            }
        }
        Stmt::Break | Stmt::Continue => {}
        Stmt::Block(stmts) => {
            for s in stmts {
                rename_stmt(s, from, to);
            }
        }
    }
}

fn rename_expr(expr: &mut Expr, from: &str, to: &str) {
    match expr {
        Expr::Name(name) => {
            if name == from {
                *name = to.to_string();
            }
        }
        Expr::Path(parts) => {
            if let Some(first) = parts.first_mut() {
                if first == from {
                    *first = to.to_string();
                }
            }
        }
        Expr::Call(f, args) => {
            rename_expr(f, from, to);
            for a in args {
                rename_expr(a, from, to);
            }
        }
        Expr::Method(recv, _, args) => {
            rename_expr(recv, from, to);
            for a in args {
                rename_expr(a, from, to);
            }
        }
        Expr::Field(base, _)
        | Expr::Unary(_, base)
        | Expr::Ref(base, _)
        | Expr::Try(base)
        | Expr::ArrayRepeat(base, _) => rename_expr(base, from, to),
        Expr::Index(base, idx) => {
            rename_expr(base, from, to);
            rename_expr(idx, from, to);
        }
        Expr::Binary(_, l, r) | Expr::Range(l, r, _) => {
            rename_expr(l, from, to);
            rename_expr(r, from, to);
        }
        Expr::StructLit(name, fields) => {
            if name == from {
                *name = to.to_string();
            }
            for (_, v) in fields {
                rename_expr(v, from, to);
            }
        }
        Expr::ArrayLit(elems) | Expr::TupleLit(elems) => {
            for e in elems {
                rename_expr(e, from, to);
            }
        }
        Expr::If { cond, then, els } => {
            rename_expr(cond, from, to);
            for s in then {
                rename_stmt(s, from, to);
            }
            if let Some(block) = els {
                for s in block {
                    rename_stmt(s, from, to);
                }
            }
        }
        Expr::While { cond, body } => {
            rename_expr(cond, from, to);
            for s in body {
                rename_stmt(s, from, to);
            }
        }
        Expr::For { iter, body, .. } => {
            rename_expr(iter, from, to);
            for s in body {
                rename_stmt(s, from, to);
            }
        }
        Expr::Match { scrut, arms } => {
            rename_expr(scrut, from, to);
            for (pat, guard, body) in arms {
                rename_pattern(pat, from, to);
                if let Some(g) = guard {
                    rename_expr(g, from, to);
                }
                for s in body {
                    rename_stmt(s, from, to);
                }
            }
        }
        Expr::Block(stmts) | Expr::Unsafe(stmts) => {
            for s in stmts {
                rename_stmt(s, from, to);
            }
        }
        Expr::Closure { params, ret, body } => {
            for p in params {
                rename_type(&mut p.ty, from, to);
            }
            rename_type(ret, from, to);
            for s in body {
                rename_stmt(s, from, to);
            }
        }
        Expr::Cast(ty, x) => {
            rename_type(ty, from, to);
            rename_expr(x, from, to);
        }
        Expr::MacroCall(name, _) => {
            if name == from {
                *name = to.to_string();
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::Str(_)
        | Expr::Char(_)
        | Expr::Unit => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pirbaba-ref-a1-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(dir: &Path, name: &str, src: &str) {
        fs::write(dir.join(name), src).unwrap();
    }

    fn run_entry(dir: &Path, entry: &str) -> crate::interp::RunResult {
        let prog = crate::check_file(&dir.join(entry)).unwrap();
        crate::interp::run(&prog)
    }

    #[test]
    fn splices_sibling_nested_and_dedups() {
        let dir = temp_dir("splice");
        write(
            &dir,
            "inner.prr",
            "fn inner_value() -> i64 { return 20; }\n",
        );
        write(
            &dir,
            "helper.prr",
            "use inner;\nfn helper_value() -> i64 { return inner_value() + 22; }\n",
        );
        write(
            &dir,
            "main.prr",
            "use helper;\nuse inner;\nfn main() -> i64 { return helper_value(); }\n",
        );
        let result = run_entry(&dir, "main.prr");
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cycle_splices_once_and_missing_module_errors() {
        let dir = temp_dir("cycle");
        write(
            &dir,
            "a.prr",
            "use b;\nfn a_value() -> i64 { return b_value() + 1; }\n",
        );
        write(
            &dir,
            "b.prr",
            "use a;\nfn b_value() -> i64 { return 41; }\n",
        );
        write(
            &dir,
            "main.prr",
            "use a;\nfn main() -> i64 { return a_value(); }\n",
        );
        let result = run_entry(&dir, "main.prr");
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        write(
            &dir,
            "bad.prr",
            "use no_such_module_a1;\nfn main() -> i64 { return 0; }\n",
        );
        let errors = crate::check_file(&dir.join("bad.prr")).unwrap_err();
        assert!(
            errors.iter().any(|d| d.msg.contains("missing module")),
            "{errors:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn namespace_alias_and_item_rename() {
        let dir = temp_dir("alias");
        write(
            &dir,
            "helper.prr",
            "fn add(a: i64, b: i64) -> i64 { return a + b; }\nstruct Box2 { v: i64 }\n",
        );
        write(
            &dir,
            "main.prr",
            "use helper as h;\nuse helper::add as jog;\nfn main() -> i64 { let b: h::Box2 = h::Box2 { v: 2 }; return jog(40, b.v); }\n",
        );
        let result = run_entry(&dir, "main.prr");
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        // Bare namespace alias and duplicate alias are errors.
        write(
            &dir,
            "bare.prr",
            "use helper as h;\nfn main() -> i64 { return h; }\n",
        );
        assert!(crate::check_file(&dir.join("bare.prr")).is_err());
        write(
            &dir,
            "dup.prr",
            "use helper as h;\nuse helper as h;\nfn main() -> i64 { return 0; }\n",
        );
        assert!(crate::check_file(&dir.join("dup.prr")).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn splice_collision_is_diagnosed() {
        let dir = temp_dir("collision");
        write(&dir, "helper.prr", "fn value() -> i64 { return 1; }\n");
        write(
            &dir,
            "main.prr",
            "use helper;\nfn value() -> i64 { return 2; }\nfn main() -> i64 { return value(); }\n",
        );
        let errors = crate::check_file(&dir.join("main.prr")).unwrap_err();
        assert!(
            errors.iter().any(|d| d.msg.contains("duplicate")),
            "{errors:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
