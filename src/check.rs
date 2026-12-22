//! Checker: name resolution, core type checking, and a borrow/move
//! model. This is the oracle side of the borrow certificate: its
//! accept/reject decisions are comparable to Pirbaba's, and every
//! divergence found by the differential harness is classified as a
//! Pirbaba bug, a reference bug, or a spec ambiguity.
//!
//! Model limits (documented, not hidden): borrow liveness is
//! statement-granularity last-use (no CFG joins), lifetimes are not
//! solved, generics are erased, trait bounds are not verified.
//! Phase 2 (A1) adds async fn/await typing, `&dyn Trait` coercion +
//! object safety, and duplicate-name (splice collision) diagnosis.

use crate::ast::*;
use crate::lexer::Diag;
use std::collections::HashMap;

#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    I64,
    Bool,
    F64,
    Char,
    Str,
    StringT,
    Unit,
    Named(String),
    Map(Box<Ty>, Box<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Array(Box<Ty>),
    Tuple(Vec<Ty>),
    Ref(Box<Ty>, bool),
    /// `&dyn Trait` / `&mut dyn Trait` (trait name, mutable).
    /// A bare `dyn Trait` resolves to `Dyn(trait, false)` and is
    /// rejected by type validation wherever it is declared.
    Dyn(String, bool),
    Future(Box<Ty>),
    Task(Box<Ty>),
    Fn,
    Any,
}

impl Ty {
    pub fn show(&self) -> String {
        match self {
            Ty::I64 => "i64".into(),
            Ty::Bool => "bool".into(),
            Ty::F64 => "f64".into(),
            Ty::Char => "char".into(),
            Ty::Str => "&str".into(),
            Ty::StringT => "String".into(),
            Ty::Unit => "()".into(),
            Ty::Named(n) => n.clone(),
            Ty::Map(k, v) => format!("Map<{}, {}>", k.show(), v.show()),
            Ty::Option(t) => format!("Option<{}>", t.show()),
            Ty::Result(a, b) => format!("Result<{}, {}>", a.show(), b.show()),
            Ty::Array(t) => format!("[{}]", t.show()),
            Ty::Tuple(ts) => {
                let inner: Vec<String> = ts.iter().map(|t| t.show()).collect();
                format!("({})", inner.join(", "))
            }
            Ty::Ref(t, m) => format!("&{}{}", if *m { "mut " } else { "" }, t.show()),
            Ty::Dyn(n, m) => format!("&{}dyn {n}", if *m { "mut " } else { "" }),
            Ty::Future(t) => format!("Future<{}>", t.show()),
            Ty::Task(t) => format!("Task<{}>", t.show()),
            Ty::Fn => "fn".into(),
            Ty::Any => "?".into(),
        }
    }

    pub fn is_copy(&self) -> bool {
        match self {
            Ty::I64 | Ty::Bool | Ty::F64 | Ty::Char | Ty::Str | Ty::Unit => true,
            Ty::Ref(_, m) => !*m,
            Ty::Any => true,
            _ => false,
        }
    }

    fn compatible(&self, other: &Ty) -> bool {
        if *self == Ty::Any || *other == Ty::Any {
            return true;
        }
        if self == other {
            return true;
        }
        // Generic type parameters (single uppercase letter) are erased
        // in Phase 1: compatible with any instantiation. A one-letter
        // struct name is therefore also permissive here; move/borrow
        // checking still applies because Named is non-Copy.
        let is_generic_param = |t: &Ty| match t {
            Ty::Named(n) => n.len() == 1 && n.chars().next().is_some_and(|c| c.is_uppercase()),
            _ => false,
        };
        if is_generic_param(self) || is_generic_param(other) {
            return true;
        }
        match (self, other) {
            (Ty::Map(a, b), Ty::Map(c, d)) => a.compatible(c) && b.compatible(d),
            (Ty::Option(a), Ty::Option(b)) => a.compatible(b),
            (Ty::Result(a, b), Ty::Result(c, d)) => a.compatible(c) && b.compatible(d),
            (Ty::Array(a), Ty::Array(b)) => a.compatible(b),
            (Ty::Future(a), Ty::Future(b)) => a.compatible(b),
            (Ty::Task(a), Ty::Task(b)) => a.compatible(b),
            (Ty::Dyn(a, _), Ty::Dyn(b, _)) => a == b,
            (Ty::Ref(a, _), Ty::Ref(b, _)) => a.compatible(b),
            (Ty::Ref(a, _), b) => a.compatible(b),
            (a, Ty::Ref(b, _)) => a.compatible(b),
            (Ty::StringT, Ty::Str) | (Ty::Str, Ty::StringT) => true,
            _ => false,
        }
    }
}

pub fn resolve(ty: &Type, aliases: &HashMap<String, Type>, depth: usize) -> Ty {
    if depth > 32 {
        return Ty::Any;
    }
    match ty {
        Type::Named(n, args) => match n.as_str() {
            "i64" | "i8" | "i16" | "i32" | "u8" | "u16" | "u32" | "u64" | "usize" | "isize" => {
                Ty::I64
            }
            "bool" => Ty::Bool,
            "f64" | "f32" => Ty::F64,
            "char" => Ty::Char,
            "str" => Ty::Str,
            "String" => Ty::StringT,
            "Option" => Ty::Option(Box::new(
                args.first()
                    .map(|a| resolve(a, aliases, depth + 1))
                    .unwrap_or(Ty::Any),
            )),
            "Result" => Ty::Result(
                Box::new(
                    args.first()
                        .map(|a| resolve(a, aliases, depth + 1))
                        .unwrap_or(Ty::Any),
                ),
                Box::new(
                    args.get(1)
                        .map(|a| resolve(a, aliases, depth + 1))
                        .unwrap_or(Ty::Any),
                ),
            ),
            "Vec" => Ty::Array(Box::new(
                args.first()
                    .map(|a| resolve(a, aliases, depth + 1))
                    .unwrap_or(Ty::Any),
            )),
            "Map" => Ty::Map(
                Box::new(
                    args.first()
                        .map(|a| resolve(a, aliases, depth + 1))
                        .unwrap_or(Ty::Any),
                ),
                Box::new(
                    args.get(1)
                        .map(|a| resolve(a, aliases, depth + 1))
                        .unwrap_or(Ty::Any),
                ),
            ),
            "Future" => Ty::Future(Box::new(
                args.first()
                    .map(|a| resolve(a, aliases, depth + 1))
                    .unwrap_or(Ty::Any),
            )),
            "Task" => Ty::Task(Box::new(
                args.first()
                    .map(|a| resolve(a, aliases, depth + 1))
                    .unwrap_or(Ty::Any),
            )),
            other => {
                if let Some(target) = aliases.get(other) {
                    resolve(target, aliases, depth + 1)
                } else {
                    Ty::Named(other.to_string())
                }
            }
        },
        Type::Ref(t, m) => {
            if matches!(**t, Type::Named(ref n, _) if n == "str") {
                Ty::Str
            } else if let Type::Dyn(n) = &**t {
                Ty::Dyn(n.clone(), *m)
            } else {
                Ty::Ref(Box::new(resolve(t, aliases, depth + 1)), *m)
            }
        }
        Type::Slice(t, _) => Ty::Array(Box::new(resolve(t, aliases, depth + 1))),
        Type::Array(t, _) => Ty::Array(Box::new(resolve(t, aliases, depth + 1))),
        Type::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| resolve(t, aliases, depth + 1)).collect()),
        Type::Fn(_, _) => Ty::Fn,
        Type::Dyn(n) => Ty::Dyn(n.clone(), false),
        Type::Ptr(_, _) => Ty::I64,
        Type::Unit => Ty::Unit,
        Type::Unknown => Ty::Any,
    }
}

/// Builtin / std arity from the shared Phase 2 std model
/// (`crate::stdmodel`, fidelity table in docs/STD_FIDELITY.md).
/// Any spelling (English/Bangla/Banglish) resolves.
pub fn builtin_arity(name: &str) -> Option<(usize, usize)> {
    if let Some(s) = crate::stdmodel::lookup_std(name) {
        return Some((s.min_args, s.max_args));
    }
    // Async builtins are typed specially in check_call; arity here so
    // name resolution knows them. `forget`/`argc`/`arg` likewise.
    Some(match name {
        "forget" => (1, 1),
        "block_on" | "spawn_task" | "ready_task" | "sleep_task" | "cancel_task" => (1, 1),
        "yield_task" => (0, 0),
        "select2" => (2, 2),
        "select3" => (3, 3),
        "select4" => (4, 4),
        "argc" => (0, 0),
        "arg" => (1, 1),
        _ => return None,
    })
}

/// Checker type for a modelled std return shape.
fn std_ret_ty(ret: crate::stdmodel::Ret) -> Ty {
    use crate::stdmodel::Ret;
    match ret {
        Ret::I64 => Ty::I64,
        Ret::Bool => Ty::Bool,
        Ret::F64 => Ty::F64,
        Ret::Char => Ty::Char,
        Ret::Str => Ty::Str,
        Ret::StringT => Ty::StringT,
        Ret::VecT => Ty::Array(Box::new(Ty::Any)),
        Ret::MapT => Ty::Map(Box::new(Ty::Any), Box::new(Ty::Any)),
        Ret::BoxT => Ty::Named("Box".to_string()),
        Ret::OptionI64 => Ty::Option(Box::new(Ty::I64)),
        Ret::OptionF64 => Ty::Option(Box::new(Ty::F64)),
        Ret::OptionChar => Ty::Option(Box::new(Ty::Char)),
        Ret::OptionAny => Ty::Option(Box::new(Ty::Any)),
        Ret::ResultII => Ty::Result(Box::new(Ty::I64), Box::new(Ty::I64)),
        Ret::Unit => Ty::Unit,
        Ret::Any => Ty::Any,
    }
}

#[derive(Clone)]
struct Var {
    ty: Ty,
    mutable: bool,
    moved: bool,
    shared_borrows: usize,
    mut_borrowed: bool,
    /// If this variable holds a borrow, (target name, mutable).
    holds: Option<(String, bool)>,
}

pub struct Checker<'a> {
    prog: &'a Program,
    aliases: HashMap<String, Type>,
    fns: HashMap<String, &'a FnDecl>,
    methods: HashMap<(String, String), &'a FnDecl>,
    scopes: Vec<HashMap<String, Var>>,
    ret_ty: Ty,
    loop_depth: usize,
    in_async: bool,
    in_defer: bool,
    /// Remaining statements in enclosing blocks, for last-use borrow
    /// release (see release_dead_borrows).
    horizon: Vec<Vec<Stmt>>,
    pub errors: Vec<Diag>,
}

#[derive(Clone, Copy, PartialEq)]
enum FnKind {
    Free,
    Method,
    TraitMethod,
}

pub fn check(prog: &Program) -> Vec<Diag> {
    let mut aliases = HashMap::new();
    for (n, t) in &prog.aliases {
        aliases.insert(n.clone(), t.clone());
    }
    let mut fns = HashMap::new();
    for f in &prog.fns {
        // A definition wins over a `decl` forward declaration.
        if f.body.is_some() || !fns.contains_key(&f.name) {
            fns.insert(f.name.clone(), f);
        }
    }
    let mut methods = HashMap::new();
    for im in &prog.impls {
        for m in &im.methods {
            methods.insert((im.type_name.clone(), m.name.clone()), m);
        }
    }
    // trait default methods as fallback
    for tr in &prog.traits {
        for m in &tr.methods {
            if m.body.is_some() {
                methods
                    .entry(("*".to_string(), m.name.clone()))
                    .or_insert(m);
            }
        }
    }
    let mut ck = Checker {
        prog,
        aliases,
        fns,
        methods,
        scopes: vec![HashMap::new()],
        ret_ty: Ty::Unit,
        loop_depth: 0,
        in_async: false,
        in_defer: false,
        horizon: Vec::new(),
        errors: Vec::new(),
    };
    ck.check_duplicates();
    ck.validate_decls();
    for (name, ty, value) in &prog.consts {
        let t = resolve(ty, &ck.aliases, 0);
        ck.check_expr(value, false);
        ck.declare(name, t, false, None);
    }
    for f in &prog.fns {
        ck.check_fn(f, FnKind::Free);
    }
    for im in &prog.impls {
        for m in &im.methods {
            ck.check_fn(m, FnKind::Method);
        }
    }
    for tr in &prog.traits {
        for m in &tr.methods {
            ck.check_fn(m, FnKind::TraitMethod);
        }
    }
    ck.errors
}

impl<'a> Checker<'a> {
    fn err(&mut self, line: usize, msg: impl Into<String>) {
        self.errors.push(Diag::new(line, 1, msg));
    }

    fn declare(&mut self, name: &str, ty: Ty, mutable: bool, holds: Option<(String, bool)>) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(
                name.to_string(),
                Var {
                    ty,
                    mutable,
                    moved: false,
                    shared_borrows: 0,
                    mut_borrowed: false,
                    holds,
                },
            );
        }
    }

    fn lookup(&self, name: &str) -> Option<&Var> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn lookup_mut(&mut self, name: &str) -> Option<&mut Var> {
        self.scopes.iter_mut().rev().find_map(|s| s.get_mut(name))
    }

    fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        if let Some(scope) = self.scopes.pop() {
            // release borrows held by variables leaving scope
            let held: Vec<(String, bool)> =
                scope.values().filter_map(|v| v.holds.clone()).collect();
            for (target, mutable) in held {
                if let Some(v) = self.lookup_mut(&target) {
                    if mutable {
                        v.mut_borrowed = false;
                    } else {
                        v.shared_borrows = v.shared_borrows.saturating_sub(1);
                    }
                }
            }
        }
        if self.scopes.is_empty() {
            self.scopes.push(HashMap::new());
        }
    }

    /// Duplicate top-level names are diagnosed, including collisions
    /// between spliced module files (the loader merges items into one
    /// global stream; silently shadowing a spliced definition would
    /// hide exactly the bugs an oracle exists to catch). Note: the
    /// product resolves spliced collisions by shadowing order
    /// (docs/SPEC_NOTES.md section 6), so this is a deliberate
    /// reference-stricter rule, recorded in docs/ASYNC_DYN_MODULES.md.
    fn check_duplicates(&mut self) {
        fn dup<'b>(errors: &mut Vec<Diag>, kind: &str, names: impl Iterator<Item = &'b str>) {
            let mut seen: Vec<&str> = Vec::new();
            for n in names {
                if seen.contains(&n) {
                    errors.push(Diag::new(
                        0,
                        1,
                        format!("duplicate {kind} `{n}` (name collision)"),
                    ));
                } else {
                    seen.push(n);
                }
            }
        }
        let prog = self.prog;
        // A `decl` forward declaration plus its definition is one
        // function, not a collision; two definitions collide.
        dup(
            &mut self.errors,
            "function",
            prog.fns
                .iter()
                .filter(|f| f.body.is_some())
                .map(|f| f.name.as_str()),
        );
        dup(
            &mut self.errors,
            "struct",
            prog.structs.iter().map(|s| s.name.as_str()),
        );
        dup(
            &mut self.errors,
            "enum",
            prog.enums.iter().map(|e| e.name.as_str()),
        );
        dup(
            &mut self.errors,
            "trait",
            prog.traits.iter().map(|t| t.name.as_str()),
        );
        dup(
            &mut self.errors,
            "const",
            prog.consts.iter().map(|(n, _, _)| n.as_str()),
        );
        dup(
            &mut self.errors,
            "type alias",
            prog.aliases.iter().map(|(n, _)| n.as_str()),
        );
    }

    /// Resolve a declared type, stripping namespace-alias prefixes
    /// (`h::Square` -> `Square`) bound by module splicing.
    fn resolve_ty(&self, ty: &Type) -> Ty {
        fn strip(ck: &Checker<'_>, ty: Ty) -> Ty {
            match ty {
                Ty::Named(n) => {
                    if let Some((head, rest)) = n.split_once("::") {
                        if ck
                            .prog
                            .namespace_aliases
                            .iter()
                            .any(|(alias, _)| alias == head)
                        {
                            return Ty::Named(rest.to_string());
                        }
                    }
                    Ty::Named(n)
                }
                Ty::Option(t) => Ty::Option(Box::new(strip(ck, *t))),
                Ty::Result(a, b) => Ty::Result(Box::new(strip(ck, *a)), Box::new(strip(ck, *b))),
                Ty::Array(t) => Ty::Array(Box::new(strip(ck, *t))),
                Ty::Tuple(ts) => Ty::Tuple(ts.into_iter().map(|t| strip(ck, t)).collect()),
                Ty::Ref(t, m) => Ty::Ref(Box::new(strip(ck, *t)), m),
                Ty::Future(t) => Ty::Future(Box::new(strip(ck, *t))),
                Ty::Task(t) => Ty::Task(Box::new(strip(ck, *t))),
                other => other,
            }
        }
        strip(self, resolve(ty, &self.aliases, 0))
    }

    fn trait_decl(&self, name: &str) -> Option<&'a TraitDecl> {
        self.prog.traits.iter().find(|t| t.name == name)
    }

    /// Does `concrete` implement `trait_name`, directly or through a
    /// subtrait impl (subtrait impl requires the supertrait impl)?
    fn impls_trait(&self, concrete: &str, trait_name: &str) -> bool {
        let mut stack: Vec<String> = self
            .prog
            .impls
            .iter()
            .filter(|im| im.type_name == concrete)
            .filter_map(|im| im.trait_name.clone())
            .collect();
        let mut visited: Vec<String> = Vec::new();
        while let Some(t) = stack.pop() {
            if t == trait_name {
                return true;
            }
            if visited.contains(&t) {
                continue;
            }
            visited.push(t.clone());
            if let Some(td) = self.trait_decl(&t) {
                for s in &td.supertraits {
                    stack.push(s.clone());
                }
            }
        }
        false
    }

    /// Object-safety for `&dyn Trait` (LANGUAGE.md): no associated
    /// types, no generic methods, no associated functions, no
    /// by-value `self` methods — in the trait or any supertrait.
    /// Returns the reason when not object-safe.
    fn object_safety_error(&self, trait_name: &str) -> Option<String> {
        let mut stack = vec![trait_name.to_string()];
        let mut visited: Vec<String> = Vec::new();
        while let Some(t) = stack.pop() {
            if visited.contains(&t) {
                continue;
            }
            visited.push(t.clone());
            let td = match self.trait_decl(&t) {
                Some(td) => td,
                None => return Some(format!("unknown trait `{t}` in dyn type")),
            };
            if !td.assoc_types.is_empty() {
                return Some(format!(
                    "trait `{t}` has associated types and is not object-safe"
                ));
            }
            for m in &td.methods {
                if !m.generics.is_empty() {
                    return Some(format!(
                        "trait `{t}` method `{}` is generic and not object-safe",
                        m.name
                    ));
                }
                match m.params.iter().find(|p| p.is_self) {
                    None => {
                        return Some(format!(
                            "trait `{t}` associated function `{}` is not object-safe",
                            m.name
                        ))
                    }
                    Some(p) if p.self_ref.is_none() => {
                        return Some(format!(
                            "trait `{t}` method `{}` takes self by value and is not object-safe",
                            m.name
                        ))
                    }
                    _ => {}
                }
            }
            for s in &td.supertraits {
                stack.push(s.clone());
            }
        }
        None
    }

    /// Trait method lookup through supertraits (for dyn dispatch).
    fn trait_method(&self, trait_name: &str, method: &str) -> Option<&'a FnDecl> {
        let mut stack = vec![trait_name.to_string()];
        let mut visited: Vec<String> = Vec::new();
        while let Some(t) = stack.pop() {
            if visited.contains(&t) {
                continue;
            }
            visited.push(t.clone());
            if let Some(td) = self.trait_decl(&t) {
                if let Some(m) = td.methods.iter().find(|m| m.name == method) {
                    return Some(m);
                }
                for s in &td.supertraits {
                    stack.push(s.clone());
                }
            }
        }
        None
    }

    /// Compatibility with dyn coercion: `&T`/`&mut T` coerces to
    /// `&dyn Trait` when T implements Trait; `&mut T` is required for
    /// `&mut dyn Trait`; `&dyn Sub` coerces to `&dyn Super`.
    fn types_compatible(&self, expected: &Ty, actual: &Ty) -> bool {
        if expected.compatible(actual) {
            // compatible() ignores dyn mutability; re-check it.
            if let (Ty::Dyn(_, em), Ty::Dyn(_, am)) = (expected, actual) {
                if *em && !*am {
                    return false;
                }
            }
            return true;
        }
        if let Ty::Dyn(trait_name, want_mut) = expected {
            match actual {
                Ty::Ref(inner, got_mut) => {
                    if *want_mut && !*got_mut {
                        return false;
                    }
                    if let Ty::Named(concrete) = &**inner {
                        return self.impls_trait(concrete, trait_name);
                    }
                    false
                }
                Ty::Dyn(actual_trait, got_mut) => {
                    if *want_mut && !*got_mut {
                        return false;
                    }
                    // &dyn Sub -> &dyn Super when Sub: Super.
                    let mut stack = vec![actual_trait.clone()];
                    let mut visited: Vec<String> = Vec::new();
                    while let Some(t) = stack.pop() {
                        if t == *trait_name {
                            return true;
                        }
                        if visited.contains(&t) {
                            continue;
                        }
                        visited.push(t.clone());
                        if let Some(td) = self.trait_decl(&t) {
                            for s in &td.supertraits {
                                stack.push(s.clone());
                            }
                        }
                    }
                    false
                }
                _ => false,
            }
        } else {
            false
        }
    }

    fn is_scalar_ty(ty: &Ty) -> bool {
        matches!(ty, Ty::I64 | Ty::Bool | Ty::F64 | Ty::Char)
    }

    /// Validate a declared type: bare `dyn` is rejected, `&dyn` and
    /// `Future`/`Task` are allowed only in value position (parameter,
    /// let, return) — not in fields, payloads, generic arguments,
    /// tuples, arrays, or behind a reference.
    fn validate_type(&mut self, ty: &Type, value_pos: bool, line: usize, depth: usize) {
        if depth > 32 {
            return;
        }
        match ty {
            Type::Dyn(n) => {
                self.err(
                    line,
                    format!("bare `dyn {n}` is not a sized type; use `&dyn {n}` or `&mut dyn {n}`"),
                );
            }
            Type::Ref(inner, _) => match &**inner {
                Type::Dyn(n) => {
                    if !value_pos {
                        self.err(
                            line,
                            format!(
                                "`&dyn {n}` is not allowed here (no dyn fields/payloads/generic arguments)"
                            ),
                        );
                    } else if let Some(reason) = self.object_safety_error(n) {
                        self.err(line, reason);
                    }
                }
                other => self.validate_type(other, false, line, depth + 1),
            },
            Type::Named(n, args) if n == "Future" || n == "Task" => {
                if !value_pos {
                    self.err(
                        line,
                        format!("`{n}` is not allowed here (no Future/Task fields/payloads/generic arguments/references)"),
                    );
                }
                match args.first() {
                    Some(arg) => {
                        let at = self.resolve_ty(arg);
                        if !Self::is_scalar_ty(&at) && at != Ty::Unit && at != Ty::Any {
                            self.err(line, format!("`{n}<{}>` payload must be scalar", at.show()));
                        }
                        self.validate_type(arg, false, line, depth + 1);
                    }
                    None => {
                        self.err(line, format!("`{n}` needs a scalar type argument"));
                    }
                }
            }
            Type::Named(n, args) => {
                if args.is_empty() {
                    if let Some(target) = self.aliases.get(n).cloned() {
                        self.validate_type(&target, value_pos, line, depth + 1);
                        return;
                    }
                }
                for a in args {
                    self.validate_type(a, false, line, depth + 1);
                }
            }
            Type::Slice(t, _) | Type::Array(t, _) | Type::Ptr(t, _) => {
                self.validate_type(t, false, line, depth + 1);
            }
            Type::Tuple(ts) => {
                for t in ts {
                    self.validate_type(t, false, line, depth + 1);
                }
            }
            Type::Fn(ps, r) => {
                for p in ps {
                    self.validate_type(p, false, line, depth + 1);
                }
                self.validate_type(r, false, line, depth + 1);
            }
            Type::Unit | Type::Unknown => {}
        }
    }

    fn validate_decls(&mut self) {
        let prog = self.prog;
        for s in &prog.structs {
            for (_, ft) in &s.fields {
                self.validate_type(ft, false, 0, 0);
            }
        }
        for e in &prog.enums {
            for (_, payload) in &e.variants {
                if let Some(t) = payload {
                    self.validate_type(t, false, 0, 0);
                }
            }
        }
        for (_, ty, _) in &prog.consts {
            self.validate_type(ty, false, 0, 0);
        }
        // Trait impl completeness + supertrait impl requirement.
        // Std derive traits (Clone/Debug/...) have no declaration in
        // the spliced program and are skipped.
        const STD_TRAITS: [&str; 6] = [
            "Clone",
            "Debug",
            "PartialEq",
            "PartialOrd",
            "Drop",
            "Default",
        ];
        for im in &prog.impls {
            let trait_name = match &im.trait_name {
                Some(t) => t.clone(),
                None => continue,
            };
            if STD_TRAITS.contains(&trait_name.as_str()) {
                continue;
            }
            let td = match self.trait_decl(&trait_name) {
                Some(td) => td,
                None => {
                    self.err(
                        0,
                        format!(
                            "impl of unknown trait `{trait_name}` for `{}`",
                            im.type_name
                        ),
                    );
                    continue;
                }
            };
            for m in &td.methods {
                if m.body.is_none() && !im.methods.iter().any(|im_m| im_m.name == m.name) {
                    self.err(
                        0,
                        format!(
                            "impl of `{trait_name}` for `{}` is missing method `{}`",
                            im.type_name, m.name
                        ),
                    );
                }
            }
            for sup in &td.supertraits {
                if STD_TRAITS.contains(&sup.as_str()) {
                    continue;
                }
                let has_super_impl = prog.impls.iter().any(|other| {
                    other.type_name == im.type_name
                        && other.trait_name.as_deref() == Some(sup.as_str())
                });
                if !has_super_impl {
                    self.err(
                        0,
                        format!(
                            "impl of `{trait_name}` for `{}` requires an impl of supertrait `{sup}`",
                            im.type_name
                        ),
                    );
                }
            }
        }
    }

    fn validate_fn_shape(&mut self, f: &FnDecl, kind: FnKind) {
        if crate::lexer::is_reserved(&f.name) && f.name != "len" {
            self.err(
                f.line,
                format!(
                    "reserved word `{}` cannot be used as a function name",
                    f.name
                ),
            );
        }
        for p in &f.params {
            if !p.is_self {
                self.validate_type(&p.ty, true, f.line, 0);
            }
        }
        self.validate_type(&f.ret, true, f.line, 0);
        if !f.is_async {
            return;
        }
        if kind != FnKind::Free {
            self.err(
                f.line,
                format!(
                    "async fn `{}`: async methods/trait methods are not supported",
                    f.name
                ),
            );
        }
        if f.name == "main" {
            self.err(f.line, "main cannot be async; drive futures with block_on");
        }
        if !f.generics.is_empty() {
            self.err(f.line, format!("async fn `{}` cannot be generic", f.name));
        }
        if f.is_unsafe {
            self.err(f.line, format!("async fn `{}` cannot be unsafe", f.name));
        }
        if f.is_inline {
            self.err(f.line, format!("async fn `{}` cannot be inline", f.name));
        }
        if f.body.is_none() {
            self.err(
                f.line,
                format!(
                    "async fn `{}` needs a body (async decl is not modelled)",
                    f.name
                ),
            );
        }
        let params: Vec<&Param> = f.params.iter().filter(|p| !p.is_self).collect();
        if params.len() > 6 {
            self.err(
                f.line,
                format!(
                    "async fn `{}` has {} parameters; at most 6 scalar parameters are allowed",
                    f.name,
                    params.len()
                ),
            );
        }
        for p in params {
            let t = self.resolve_ty(&p.ty);
            if !Self::is_scalar_ty(&t) && t != Ty::Any {
                self.err(
                    f.line,
                    format!(
                        "async fn `{}` parameter `{}` is {}; async parameters must be scalar",
                        f.name,
                        p.name,
                        t.show()
                    ),
                );
            }
        }
        let ret = self.resolve_ty(&f.ret);
        if !Self::is_scalar_ty(&ret) && ret != Ty::Unit && ret != Ty::Any {
            self.err(
                f.line,
                format!(
                    "async fn `{}` returns {}; async return must be scalar",
                    f.name,
                    ret.show()
                ),
            );
        }
    }

    fn check_fn(&mut self, f: &FnDecl, kind: FnKind) {
        self.validate_fn_shape(f, kind);
        let body = match &f.body {
            Some(b) => b,
            None => return,
        };
        self.ret_ty = self.resolve_ty(&f.ret);
        let saved_async = self.in_async;
        let saved_defer = self.in_defer;
        self.in_async = f.is_async;
        self.in_defer = false;
        self.push_scope();
        for p in &f.params {
            let ty = if p.is_self {
                Ty::Any
            } else {
                self.resolve_ty(&p.ty)
            };
            self.declare(&p.name, ty, p.mutable || p.self_ref == Some(true), None);
        }
        self.check_block(body);
        self.pop_scope();
        self.in_async = saved_async;
        self.in_defer = saved_defer;
    }

    fn check_block(&mut self, stmts: &[Stmt]) {
        self.push_scope();
        self.check_stmts_with_horizon(stmts);
        self.pop_scope();
    }

    fn check_stmts_with_horizon(&mut self, stmts: &[Stmt]) {
        for (i, s) in stmts.iter().enumerate() {
            self.horizon.push(stmts[i + 1..].to_vec());
            self.release_dead_borrows(s);
            self.check_stmt(s);
            self.horizon.pop();
        }
    }

    /// Last-use borrow release at statement granularity: a borrow
    /// held by a variable that is mentioned neither in the current
    /// statement nor in any remaining statement of enclosing blocks
    /// (loop bodies are pushed whole, so next-iteration uses count)
    /// is released before the current statement is checked. This is
    /// the NLL behaviour the shipped dyn example relies on
    /// (`let d: &dyn Shape = &sq; ... d.area(); let e: &mut dyn
    /// Shape = &mut sq;`). Within one statement ordering is not
    /// modelled; mentions are conservative (any name occurrence,
    /// including rebinding, keeps the borrow).
    fn release_dead_borrows(&mut self, current: &Stmt) {
        let mut held: Vec<(String, String, bool)> = Vec::new();
        for scope in &self.scopes {
            for (holder, v) in scope {
                if let Some((target, mutable)) = &v.holds {
                    held.push((holder.clone(), target.clone(), *mutable));
                }
            }
        }
        for (holder, target, mutable) in held {
            let mentioned = stmt_mentions(current, &holder)
                || self
                    .horizon
                    .iter()
                    .flat_map(|frame| frame.iter())
                    .any(|s| stmt_mentions(s, &holder));
            if mentioned {
                continue;
            }
            if let Some(v) = self.lookup_mut(&target) {
                if mutable {
                    v.mut_borrowed = false;
                } else {
                    v.shared_borrows = v.shared_borrows.saturating_sub(1);
                }
            }
            if let Some(v) = self.lookup_mut(&holder) {
                v.holds = None;
            }
        }
    }

    fn bind_pattern(&mut self, pat: &Pattern, ty: &Ty, _line: usize) {
        match pat {
            Pattern::Wildcard => {}
            Pattern::Binding(name, mutable) => {
                self.declare(name, ty.clone(), *mutable, None);
            }
            Pattern::Literal(_) => {}
            Pattern::Ctor(name, subs) => {
                let inner = match ty {
                    Ty::Option(t) => (**t).clone(),
                    Ty::Result(a, b) => {
                        if name.ends_with("Err") {
                            (**b).clone()
                        } else {
                            (**a).clone()
                        }
                    }
                    Ty::Named(enum_name) => self
                        .prog
                        .enums
                        .iter()
                        .find(|e| &e.name == enum_name)
                        .and_then(|e| {
                            e.variants
                                .iter()
                                .find(|(v, _)| name.ends_with(v.as_str()))
                                .and_then(|(_, p)| p.clone())
                        })
                        .map(|t| self.resolve_ty(&t))
                        .unwrap_or(Ty::Any),
                    _ => Ty::Any,
                };
                for sub in subs {
                    self.bind_pattern(sub, &inner, _line);
                }
            }
            Pattern::Tuple(subs) => {
                let elems = match ty {
                    Ty::Tuple(ts) => ts.clone(),
                    _ => vec![Ty::Any; subs.len()],
                };
                for (sub, t) in subs.iter().zip(elems.iter()) {
                    self.bind_pattern(sub, t, _line);
                }
            }
        }
    }

    fn check_stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Let {
                pat,
                ty,
                init,
                else_block,
                line,
            } => {
                if let Some(t) = ty {
                    self.validate_type(t, true, *line, 0);
                }
                let declared = ty.as_ref().map(|t| self.resolve_ty(t));
                let mut holds = None;
                let init_ty = match init {
                    Some(e) => {
                        if let Expr::Ref(target, mutable) = e {
                            if let Expr::Name(n) = &**target {
                                holds = Some((n.clone(), *mutable));
                            }
                        }
                        self.check_expr(e, true)
                    }
                    None => Ty::Any,
                };
                if let (Some(d), true) = (&declared, init.is_some()) {
                    if !self.types_compatible(d, &init_ty) {
                        self.err(
                            *line,
                            format!(
                                "type mismatch: declared {} but value is {}",
                                d.show(),
                                init_ty.show()
                            ),
                        );
                    }
                }
                let bind_ty = declared.unwrap_or(init_ty);
                match pat {
                    Pattern::Binding(name, mutable) => {
                        self.declare(name, bind_ty, *mutable, holds);
                    }
                    other => {
                        self.bind_pattern(other, &bind_ty, *line);
                        if let Some(eb) = else_block {
                            self.check_block(eb);
                        }
                    }
                }
            }
            Stmt::Assign {
                target,
                op,
                value,
                line,
            } => {
                let value_ty = self.check_expr(value, op == "=");
                match target {
                    Expr::Name(name) => {
                        let var = self.lookup(name).cloned();
                        match var {
                            None => {
                                if self.fns.contains_key(name) {
                                    self.err(*line, format!("cannot assign to function `{name}`"));
                                } else {
                                    self.err(*line, format!("unknown name `{name}`"));
                                }
                            }
                            Some(v) => {
                                if !v.mutable && !matches!(v.ty, Ty::Ref(_, true)) {
                                    self.err(
                                        *line,
                                        format!("cannot assign to immutable binding `{name}`"),
                                    );
                                }
                                if v.mut_borrowed {
                                    self.err(
                                        *line,
                                        format!("cannot assign to `{name}` while mutably borrowed"),
                                    );
                                }
                                if op == "=" && !self.types_compatible(&v.ty, &value_ty) {
                                    self.err(
                                        *line,
                                        format!(
                                            "type mismatch: `{name}` is {} but value is {}",
                                            v.ty.show(),
                                            value_ty.show()
                                        ),
                                    );
                                }
                                if let Some(vm) = self.lookup_mut(name) {
                                    vm.moved = false;
                                }
                            }
                        }
                    }
                    Expr::Field(base, field) => {
                        let base_ty = self.check_expr(base, false);
                        if let Ty::Named(n) = &base_ty {
                            if let Some(sd) = self.prog.structs.iter().find(|s| &s.name == n) {
                                if !sd.fields.iter().any(|(f, _)| f == field) {
                                    self.err(*line, format!("struct `{n}` has no field `{field}`"));
                                }
                            }
                        }
                        if let Expr::Name(n) = &**base {
                            if let Some(v) = self.lookup(n) {
                                if !v.mutable && !matches!(v.ty, Ty::Ref(_, true)) {
                                    self.err(
                                        *line,
                                        format!(
                                            "cannot assign to field of immutable binding `{n}`"
                                        ),
                                    );
                                }
                            }
                        }
                    }
                    Expr::Unary(op2, inner) if op2 == "*" => {
                        self.check_expr(inner, false);
                    }
                    Expr::Index(base, idx) => {
                        self.check_expr(base, false);
                        self.check_expr(idx, false);
                    }
                    _ => {
                        self.check_expr(target, false);
                    }
                }
            }
            Stmt::Expr(e) => {
                self.check_expr(e, false);
            }
            Stmt::Return(value, line) => {
                if let Some(e) = value {
                    let t = self.check_expr(e, true);
                    if !self.types_compatible(&self.ret_ty.clone(), &t) {
                        self.err(
                            *line,
                            format!(
                                "return type mismatch: function returns {} but value is {}",
                                self.ret_ty.show(),
                                t.show()
                            ),
                        );
                    }
                }
            }
            Stmt::Break | Stmt::Continue => {
                if self.loop_depth == 0 {
                    self.err(0, "break/continue outside a loop");
                }
            }
            Stmt::Defer(e) => {
                let saved = self.in_defer;
                self.in_defer = true;
                self.check_expr(e, false);
                self.in_defer = saved;
            }
            Stmt::Block(stmts) => self.check_block(stmts),
        }
    }

    fn use_name(&mut self, name: &str, move_pos: bool, line: usize) -> Ty {
        if let Some(v) = self.lookup(name).cloned() {
            if v.moved {
                self.err(line, format!("use of moved value `{name}`"));
                return v.ty;
            }
            if move_pos && !v.ty.is_copy() {
                if v.shared_borrows > 0 || v.mut_borrowed {
                    self.err(line, format!("cannot move `{name}` while it is borrowed"));
                }
                if let Some(vm) = self.lookup_mut(name) {
                    vm.moved = true;
                }
            }
            return v.ty;
        }
        if self
            .prog
            .namespace_aliases
            .iter()
            .any(|(alias, _)| alias == name)
        {
            self.err(
                line,
                format!("bare namespace alias `{name}`; use `{name}::item`"),
            );
            return Ty::Any;
        }
        if let Some(f) = self.fns.get(name) {
            if f.is_async {
                self.err(
                    line,
                    format!("async fn `{name}` cannot be used as a value; call it to get a Future"),
                );
                return Ty::Any;
            }
            return Ty::Fn;
        }
        if name == "None" {
            return Ty::Option(Box::new(Ty::Any));
        }
        if builtin_arity(name).is_some() || crate::stdmodel::is_diagnostic_std(name) {
            return Ty::Fn;
        }
        self.err(line, format!("unknown name `{name}`"));
        Ty::Any
    }

    fn check_call_args(&mut self, params: &[Param], args: &[Expr], line: usize, what: &str) {
        let expected: Vec<&Param> = params.iter().filter(|p| !p.is_self).collect();
        if expected.len() != args.len() {
            self.err(
                line,
                format!(
                    "wrong number of arguments to `{what}`: expected {}, got {}",
                    expected.len(),
                    args.len()
                ),
            );
            for a in args {
                self.check_expr(a, true);
            }
            return;
        }
        for (p, a) in expected.iter().zip(args.iter()) {
            let at = self.check_expr(a, true);
            let pt = self.resolve_ty(&p.ty);
            if !self.types_compatible(&pt, &at) {
                self.err(
                    line,
                    format!(
                        "argument type mismatch for `{what}`: expected {}, got {}",
                        pt.show(),
                        at.show()
                    ),
                );
            }
        }
    }

    pub fn check_expr(&mut self, e: &Expr, move_pos: bool) -> Ty {
        match e {
            Expr::Int(_) => Ty::I64,
            Expr::Float(_) => Ty::F64,
            Expr::Bool(_) => Ty::Bool,
            Expr::Str(_) => Ty::Str,
            Expr::Char(_) => Ty::Char,
            Expr::Unit => Ty::Unit,
            Expr::Name(name) => self.use_name(name, move_pos, 0),
            Expr::Path(parts) => {
                // Namespace alias `h::name` resolves to the spliced
                // global `name` (module splicing, section 6).
                if parts.len() == 2
                    && self
                        .prog
                        .namespace_aliases
                        .iter()
                        .any(|(alias, _)| alias == &parts[0])
                {
                    return self.use_name(&parts[1].clone(), move_pos, 0);
                }
                // Enum::Variant or Type::assoc handled at call; bare path
                if parts.len() == 2 {
                    if let Some(ed) = self.prog.enums.iter().find(|en| en.name == parts[0]) {
                        if ed.variants.iter().any(|(v, _)| v == &parts[1]) {
                            return Ty::Named(parts[0].clone());
                        }
                        self.err(
                            0,
                            format!("enum `{}` has no variant `{}`", parts[0], parts[1]),
                        );
                        return Ty::Any;
                    }
                }
                Ty::Any
            }
            Expr::Call(callee, args) => self.check_call(callee, args),
            Expr::Method(recv, name, args) => {
                let recv_ty = self.check_expr(recv, false);
                // dyn dispatch: method must come from the trait (or a
                // supertrait); &mut self needs a &mut dyn receiver.
                if let Ty::Dyn(trait_name, mutable) = &recv_ty {
                    let trait_name = trait_name.clone();
                    let mutable = *mutable;
                    return match self.trait_method(&trait_name, name) {
                        Some(m) => {
                            if let Some(p) = m.params.iter().find(|p| p.is_self) {
                                if p.self_ref == Some(true) && !mutable {
                                    self.err(
                                        0,
                                        format!(
                                            "cannot call &mut self method `{name}` through &dyn {trait_name}; use &mut dyn {trait_name}"
                                        ),
                                    );
                                }
                                if p.self_ref.is_none() {
                                    self.err(
                                        0,
                                        format!(
                                            "cannot call by-value self method `{name}` through dyn {trait_name}"
                                        ),
                                    );
                                }
                            }
                            self.check_call_args(&m.params, args, m.line, name);
                            self.resolve_ty(&m.ret)
                        }
                        None => {
                            for a in args {
                                self.check_expr(a, true);
                            }
                            self.err(0, format!("no method `{name}` on `&dyn {trait_name}`"));
                            Ty::Any
                        }
                    };
                }
                let type_name = match &recv_ty {
                    Ty::Named(n) => n.clone(),
                    Ty::Ref(t, _) => match &**t {
                        Ty::Named(n) => n.clone(),
                        _ => String::new(),
                    },
                    Ty::StringT => "String".to_string(),
                    Ty::Array(_) => "Vec".to_string(),
                    Ty::Map(_, _) => "Map".to_string(),
                    Ty::Str => "str".to_string(),
                    _ => String::new(),
                };
                if name == "len" {
                    if !args.is_empty() {
                        self.err(0, "len() takes no arguments");
                    }
                    return Ty::I64;
                }
                let method = self
                    .methods
                    .get(&(type_name.clone(), name.clone()))
                    .copied()
                    .or_else(|| self.methods.get(&("*".to_string(), name.clone())).copied());
                match method {
                    Some(m) => {
                        // &mut self on immutable receiver
                        if let Some(p) = m.params.iter().find(|p| p.is_self) {
                            if p.self_ref == Some(true) {
                                if let Expr::Name(n) = &**recv {
                                    if let Some(v) = self.lookup(n) {
                                        if !v.mutable && !matches!(v.ty, Ty::Ref(_, true)) {
                                            self.err(
                                                0,
                                                format!(
                                                    "cannot call &mut self method `{name}` on immutable `{n}`"
                                                ),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        self.check_call_args(&m.params, args, m.line, name);
                        self.resolve_ty(&m.ret)
                    }
                    None => {
                        for a in args {
                            self.check_expr(a, true);
                        }
                        // std methods on String/Vec/str are permissive in Phase 1
                        if matches!(
                            type_name.as_str(),
                            "String" | "Vec" | "Map" | "Box" | "str" | ""
                        ) {
                            Ty::Any
                        } else {
                            self.err(0, format!("no method `{name}` on `{type_name}`"));
                            Ty::Any
                        }
                    }
                }
            }
            Expr::Field(base, field) => {
                let base_ty = self.check_expr(base, false);
                if let Ty::Dyn(trait_name, _) = &base_ty {
                    self.err(
                        0,
                        format!("no field `{field}` on `&dyn {trait_name}` (dyn values expose trait methods only)"),
                    );
                    return Ty::Any;
                }
                let named = match &base_ty {
                    Ty::Named(n) => Some(n.clone()),
                    Ty::Ref(t, _) => match &**t {
                        Ty::Named(n) => Some(n.clone()),
                        _ => None,
                    },
                    Ty::Tuple(ts) => {
                        if let Ok(idx) = field.parse::<usize>() {
                            return ts.get(idx).cloned().unwrap_or(Ty::Any);
                        }
                        None
                    }
                    _ => None,
                };
                if let Some(n) = named {
                    if let Some(sd) = self.prog.structs.iter().find(|s| s.name == n) {
                        if let Some((_, ft)) = sd.fields.iter().find(|(f, _)| f == field) {
                            return self.resolve_ty(ft);
                        }
                        self.err(0, format!("struct `{n}` has no field `{field}`"));
                        return Ty::Any;
                    }
                }
                Ty::Any
            }
            Expr::Index(base, idx) => {
                let base_ty = self.check_expr(base, false);
                let idx_ty = self.check_expr(idx, false);
                if idx_ty != Ty::I64 && idx_ty != Ty::Any {
                    self.err(0, "index must be an integer");
                }
                match base_ty {
                    Ty::Array(t) => *t,
                    Ty::Str | Ty::StringT => Ty::I64,
                    _ => Ty::Any,
                }
            }
            Expr::Binary(op, l, r) => {
                let lt = self.check_expr(l, false);
                let rt = self.check_expr(r, false);
                match op.as_str() {
                    "&&" | "||" => {
                        if (lt != Ty::Bool && lt != Ty::Any) || (rt != Ty::Bool && rt != Ty::Any) {
                            self.err(0, format!("`{op}` needs bool operands"));
                        }
                        Ty::Bool
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        if !lt.compatible(&rt) {
                            self.err(
                                0,
                                format!("cannot compare {} with {}", lt.show(), rt.show()),
                            );
                        }
                        Ty::Bool
                    }
                    "+" | "-" | "*" | "/" | "%" => {
                        if lt == Ty::F64 || rt == Ty::F64 {
                            if lt != Ty::F64 && lt != Ty::Any || rt != Ty::F64 && rt != Ty::Any {
                                self.err(0, "no mixed i64/f64 arithmetic");
                            }
                            Ty::F64
                        } else if lt == Ty::Bool || rt == Ty::Bool {
                            self.err(0, format!("`{op}` on bool"));
                            Ty::Any
                        } else {
                            Ty::I64
                        }
                    }
                    "&" | "|" | "^" | "<<" | ">>" => {
                        if lt == Ty::Bool && rt == Ty::Bool {
                            Ty::Bool
                        } else {
                            Ty::I64
                        }
                    }
                    _ => Ty::Any,
                }
            }
            Expr::Unary(op, x) => {
                if op == "await" {
                    if !self.in_async {
                        self.err(0, "`await` is only allowed inside an async fn");
                    }
                    if self.in_defer {
                        self.err(0, "`await` inside `defer` is not allowed");
                    }
                    // A live borrow across await is a compile error
                    // (frame address changes between polls). Borrow
                    // liveness here is block-scoped, so a borrow whose
                    // holder is still in scope counts as live even if
                    // its last use was before the await (documented
                    // stricter-than-NLL limit).
                    let borrowed: Vec<String> = self
                        .scopes
                        .iter()
                        .flat_map(|s| s.iter())
                        .filter(|(_, v)| v.shared_borrows > 0 || v.mut_borrowed)
                        .map(|(n, _)| n.clone())
                        .collect();
                    for n in borrowed {
                        self.err(0, format!("borrow of `{n}` is live across `await`"));
                    }
                    let t = self.check_expr(x, true);
                    return match t {
                        Ty::Future(inner) | Ty::Task(inner) => *inner,
                        Ty::Any => Ty::Any,
                        other => {
                            self.err(
                                0,
                                format!("`await` needs a Future/Task, got {}", other.show()),
                            );
                            Ty::Any
                        }
                    };
                }
                let t = self.check_expr(x, false);
                match op.as_str() {
                    "!" => {
                        if t != Ty::Bool && t != Ty::Any {
                            self.err(0, "`!` needs a bool operand");
                        }
                        Ty::Bool
                    }
                    "-" => t,
                    "*" => match t {
                        Ty::Ref(inner, _) => *inner,
                        _ => Ty::Any,
                    },
                    _ => Ty::Any,
                }
            }
            Expr::Ref(target, mutable) => {
                // borrow of a named place
                let place = match &**target {
                    Expr::Name(n) => Some(n.clone()),
                    Expr::Field(base, _) => match &**base {
                        Expr::Name(n) => Some(n.clone()),
                        _ => None,
                    },
                    _ => None,
                };
                let inner = self.check_expr(target, false);
                if let Some(n) = place {
                    if let Some(v) = self.lookup(&n).cloned() {
                        if v.moved {
                            self.err(0, format!("borrow of moved value `{n}`"));
                        }
                        if *mutable {
                            if !v.mutable && !matches!(v.ty, Ty::Ref(_, true)) {
                                self.err(0, format!("cannot borrow immutable `{n}` as mutable"));
                            }
                            if v.shared_borrows > 0 {
                                self.err(
                                    0,
                                    format!(
                                        "cannot borrow `{n}` as mutable while shared borrow is live"
                                    ),
                                );
                            }
                            if v.mut_borrowed {
                                self.err(0, format!("`{n}` is already mutably borrowed"));
                            }
                        } else if v.mut_borrowed {
                            self.err(
                                0,
                                format!("cannot borrow `{n}` as shared while mutably borrowed"),
                            );
                        }
                    }
                    // register the borrow; released at scope exit via holder,
                    // or immediately if this is a call argument (holder None
                    // tracking is approximated by the caller in let position).
                    if let Some(vm) = self.lookup_mut(&n) {
                        if *mutable {
                            vm.mut_borrowed = true;
                        } else {
                            vm.shared_borrows += 1;
                        }
                    }
                    // If not stored in a let holder, this borrow is transient:
                    // the checker's caller cannot tell, so release happens in
                    // check_call after arguments. For let position the holder
                    // keeps it (double-count avoided by scope release).
                }
                Ty::Ref(Box::new(inner), *mutable)
            }
            Expr::StructLit(name, fields) => {
                let sd = self.prog.structs.iter().find(|s| &s.name == name).cloned();
                match sd {
                    Some(sd) => {
                        for (fname, fty) in &sd.fields {
                            match fields.iter().find(|(f, _)| f == fname) {
                                Some((_, value)) => {
                                    let vt = self.check_expr(value, true);
                                    let dt = self.resolve_ty(fty);
                                    if !dt.compatible(&vt) {
                                        self.err(
                                            0,
                                            format!(
                                                "field `{fname}` is {} but value is {}",
                                                dt.show(),
                                                vt.show()
                                            ),
                                        );
                                    }
                                }
                                None => {
                                    self.err(
                                        0,
                                        format!("missing field `{fname}` in `{name}` literal"),
                                    );
                                }
                            }
                        }
                        for (fname, value) in fields {
                            if !sd.fields.iter().any(|(f, _)| f == fname) {
                                self.err(0, format!("struct `{name}` has no field `{fname}`"));
                                self.check_expr(value, true);
                            }
                        }
                        Ty::Named(name.clone())
                    }
                    None => {
                        for (_, value) in fields {
                            self.check_expr(value, true);
                        }
                        self.err(0, format!("unknown struct `{name}`"));
                        Ty::Any
                    }
                }
            }
            Expr::ArrayLit(elems) => {
                let mut elem_ty = Ty::Any;
                for e in elems {
                    elem_ty = self.check_expr(e, true);
                }
                Ty::Array(Box::new(elem_ty))
            }
            Expr::ArrayRepeat(v, _) => {
                let t = self.check_expr(v, false);
                Ty::Array(Box::new(t))
            }
            Expr::TupleLit(elems) => {
                Ty::Tuple(elems.iter().map(|e| self.check_expr(e, true)).collect())
            }
            Expr::If { cond, then, els } => {
                let ct = self.check_expr(cond, false);
                if ct != Ty::Bool && ct != Ty::Any {
                    self.err(0, "if condition must be bool");
                }
                self.check_block(then);
                if let Some(els) = els {
                    self.check_block(els);
                }
                Ty::Unit
            }
            Expr::While { cond, body } => {
                let ct = self.check_expr(cond, false);
                if ct != Ty::Bool && ct != Ty::Any {
                    self.err(0, "while condition must be bool");
                }
                self.loop_depth += 1;
                // Whole loop on the horizon: a borrow used in the body
                // is live again next iteration.
                self.horizon.push(vec![Stmt::Expr(e.clone())]);
                self.check_block(body);
                self.horizon.pop();
                self.loop_depth -= 1;
                Ty::Unit
            }
            Expr::For { var, iter, body } => {
                self.check_expr(iter, false);
                self.push_scope();
                self.declare(var, Ty::I64, false, None);
                self.loop_depth += 1;
                self.horizon.push(vec![Stmt::Expr(e.clone())]);
                self.check_stmts_with_horizon(body);
                self.horizon.pop();
                self.loop_depth -= 1;
                self.pop_scope();
                Ty::Unit
            }
            Expr::Range(a, b, _) => {
                self.check_expr(a, false);
                self.check_expr(b, false);
                Ty::Any
            }
            Expr::Match { scrut, arms } => {
                let scrut_ty = self.check_expr(scrut, true);
                self.check_exhaustive(&scrut_ty, arms);
                let mut result = Ty::Unit;
                for (pat, guard, body) in arms {
                    self.push_scope();
                    self.bind_pattern(pat, &scrut_ty, 0);
                    if let Some(g) = guard {
                        self.check_expr(g, false);
                    }
                    self.check_stmts_with_horizon(body);
                    if let Some(Stmt::Expr(e)) = body.last() {
                        result = self.check_expr(e, false);
                    }
                    self.pop_scope();
                }
                result
            }
            Expr::Block(stmts) => {
                self.check_block(stmts);
                Ty::Unit
            }
            Expr::Closure { params, ret, body } => {
                // A closure is not async even inside an async fn.
                let saved_async = self.in_async;
                self.in_async = false;
                self.push_scope();
                for p in params {
                    self.validate_type(&p.ty, true, 0, 0);
                    let t = self.resolve_ty(&p.ty);
                    self.declare(&p.name, t, p.mutable, None);
                }
                self.check_stmts_with_horizon(body);
                self.pop_scope();
                self.in_async = saved_async;
                let _ = ret;
                Ty::Fn
            }
            Expr::Cast(ty, x) => {
                self.check_expr(x, false);
                self.resolve_ty(ty)
            }
            Expr::Try(x) => {
                let t = self.check_expr(x, true);
                match t {
                    Ty::Option(inner) => *inner,
                    Ty::Result(ok, _) => *ok,
                    _ => Ty::Any,
                }
            }
            Expr::Unsafe(stmts) => {
                self.check_block(stmts);
                Ty::Unit
            }
            Expr::MacroCall(name, _) => {
                match crate::parser::expand_macro(name) {
                    Some(stmts) => {
                        self.check_block(&stmts);
                    }
                    None => {
                        self.err(
                            0,
                            format!(
                                "macro `{name}`: reference supports only the simple () => {{ ... }} rule shape"
                            ),
                        );
                    }
                }
                Ty::Unit
            }
        }
    }

    fn check_exhaustive(&mut self, scrut_ty: &Ty, arms: &[(Pattern, Option<Expr>, Vec<Stmt>)]) {
        let has_wildcard = arms.iter().any(|(p, g, _)| {
            g.is_none() && matches!(p, Pattern::Wildcard | Pattern::Binding(_, _))
        });
        if has_wildcard {
            return;
        }
        let covered: Vec<String> = arms
            .iter()
            .filter_map(|(p, _, _)| match p {
                Pattern::Ctor(name, _) => {
                    Some(name.rsplit("::").next().unwrap_or(name).to_string())
                }
                Pattern::Literal(Expr::Bool(b)) => Some(b.to_string()),
                _ => None,
            })
            .collect();
        let required: Vec<String> = match scrut_ty {
            Ty::Option(_) => vec!["Some".into(), "None".into()],
            Ty::Result(_, _) => vec!["Ok".into(), "Err".into()],
            Ty::Bool => vec!["true".into(), "false".into()],
            Ty::Named(n) => self
                .prog
                .enums
                .iter()
                .find(|e| &e.name == n)
                .map(|e| e.variants.iter().map(|(v, _)| v.clone()).collect())
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        for req in required {
            if !covered.contains(&req) {
                self.err(0, format!("non-exhaustive match: missing `{req}`"));
            }
        }
    }

    fn check_call(&mut self, callee: &Expr, args: &[Expr]) -> Ty {
        // snapshot borrow counts to release transient call-argument borrows
        let snapshot: Vec<(String, usize, bool)> = self
            .scopes
            .iter()
            .flat_map(|s| {
                s.iter()
                    .map(|(n, v)| (n.clone(), v.shared_borrows, v.mut_borrowed))
                    .collect::<Vec<_>>()
            })
            .collect();
        let result = self.check_call_inner(callee, args);
        for (name, shared, mutb) in snapshot {
            if let Some(v) = self.lookup_mut(&name) {
                v.shared_borrows = shared;
                v.mut_borrowed = mutb;
            }
        }
        result
    }

    /// Typed async builtins (LANGUAGE.md section 8a). Returns None
    /// when `name` is not one of them. A user fn with the same name
    /// wins for the non-reserved spellings (ready_task etc.) because
    /// check_call_inner consults user fns first.
    fn check_async_builtin(&mut self, name: &str, args: &[Expr]) -> Option<Ty> {
        fn future_inner(ty: &Ty) -> Option<Ty> {
            match ty {
                Ty::Future(inner) | Ty::Task(inner) => Some((**inner).clone()),
                _ => None,
            }
        }
        let arity = |ck: &mut Self, want: usize| -> bool {
            if args.len() != want {
                ck.err(
                    0,
                    format!(
                        "wrong number of arguments to `{name}`: expected {want}, got {}",
                        args.len()
                    ),
                );
                for a in args {
                    ck.check_expr(a, true);
                }
                false
            } else {
                true
            }
        };
        Some(match name {
            "block_on" => {
                if self.in_async {
                    self.err(0, "`block_on` is sync-only; use `await` inside an async fn");
                }
                if !arity(self, 1) {
                    return Some(Ty::Any);
                }
                let t = self.check_expr(&args[0], true);
                match future_inner(&t) {
                    Some(inner) => inner,
                    None if t == Ty::Any => Ty::Any,
                    None => {
                        self.err(
                            0,
                            format!("`block_on` needs a Future/Task, got {}", t.show()),
                        );
                        Ty::Any
                    }
                }
            }
            "spawn_task" => {
                if !arity(self, 1) {
                    return Some(Ty::Any);
                }
                let t = self.check_expr(&args[0], true);
                match &t {
                    Ty::Future(inner) => Ty::Task(inner.clone()),
                    Ty::Any => Ty::Any,
                    other => {
                        self.err(
                            0,
                            format!("`spawn_task` needs a Future, got {}", other.show()),
                        );
                        Ty::Any
                    }
                }
            }
            "ready_task" => {
                if !arity(self, 1) {
                    return Some(Ty::Any);
                }
                let t = self.check_expr(&args[0], true);
                if !Self::is_scalar_ty(&t) && t != Ty::Any {
                    self.err(
                        0,
                        format!("`ready_task` value must be scalar, got {}", t.show()),
                    );
                }
                Ty::Future(Box::new(t))
            }
            "sleep_task" => {
                if !arity(self, 1) {
                    return Some(Ty::Any);
                }
                let t = self.check_expr(&args[0], true);
                if t != Ty::I64 && t != Ty::Any {
                    self.err(0, "`sleep_task` milliseconds must be i64");
                }
                Ty::Future(Box::new(Ty::I64))
            }
            "yield_task" => {
                if !arity(self, 0) {
                    return Some(Ty::Any);
                }
                Ty::Future(Box::new(Ty::I64))
            }
            "cancel_task" => {
                if !arity(self, 1) {
                    return Some(Ty::Any);
                }
                // Does not consume the task.
                let t = self.check_expr(&args[0], false);
                match &t {
                    Ty::Task(_) | Ty::Any => Ty::I64,
                    other => {
                        self.err(
                            0,
                            format!("`cancel_task` needs a Task, got {}", other.show()),
                        );
                        Ty::Any
                    }
                }
            }
            "select2" | "select3" | "select4" => {
                let want = match name {
                    "select2" => 2,
                    "select3" => 3,
                    _ => 4,
                };
                if !arity(self, want) {
                    return Some(Ty::Any);
                }
                let mut inner: Option<Ty> = None;
                for a in args {
                    let t = self.check_expr(a, true);
                    match future_inner(&t) {
                        Some(i) => match &inner {
                            None => inner = Some(i),
                            Some(prev) => {
                                if !prev.compatible(&i) {
                                    self.err(
                                        0,
                                        format!(
                                            "`{name}` arms must share one scalar type, got {} and {}",
                                            prev.show(),
                                            i.show()
                                        ),
                                    );
                                }
                            }
                        },
                        None if t == Ty::Any => {}
                        None => {
                            self.err(
                                0,
                                format!("`{name}` arm needs a Future/Task, got {}", t.show()),
                            );
                        }
                    }
                }
                Ty::Future(Box::new(inner.unwrap_or(Ty::Any)))
            }
            "forget" => {
                if !arity(self, 1) {
                    return Some(Ty::Any);
                }
                self.check_expr(&args[0], true);
                // Return type is not specified; stay permissive.
                Ty::Any
            }
            _ => return None,
        })
    }

    fn check_call_inner(&mut self, callee: &Expr, args: &[Expr]) -> Ty {
        match callee {
            Expr::Name(name) => {
                match name.as_str() {
                    "Some" => {
                        let t = args
                            .first()
                            .map(|a| self.check_expr(a, true))
                            .unwrap_or(Ty::Any);
                        return Ty::Option(Box::new(t));
                    }
                    "Ok" => {
                        let t = args
                            .first()
                            .map(|a| self.check_expr(a, true))
                            .unwrap_or(Ty::Any);
                        return Ty::Result(Box::new(t), Box::new(Ty::Any));
                    }
                    "Err" => {
                        let t = args
                            .first()
                            .map(|a| self.check_expr(a, true))
                            .unwrap_or(Ty::Any);
                        return Ty::Result(Box::new(Ty::Any), Box::new(t));
                    }
                    _ => {}
                }
                if let Some(f) = self.fns.get(name).copied() {
                    self.check_call_args(&f.params, args, f.line, name);
                    let ret = self.resolve_ty(&f.ret);
                    // Calling an async fn is lazy: it yields a Future,
                    // the body runs only when driven (await/block_on).
                    if f.is_async {
                        return Ty::Future(Box::new(ret));
                    }
                    return ret;
                }
                if let Some(t) = self.check_async_builtin(name, args) {
                    return t;
                }
                if let Some(std_fn) = crate::stdmodel::lookup_std(name) {
                    for a in args {
                        self.check_expr(a, true);
                    }
                    if std_fn.fidelity == crate::stdmodel::Fidelity::Diagnostic {
                        self.err(
                            0,
                            format!(
                                "std function `{name}` is not modelled in pirbaba-ref \
                                 Phase 2 (diagnostic stub, see docs/STD_FIDELITY.md)"
                            ),
                        );
                        return Ty::Any;
                    }
                    if args.len() < std_fn.min_args || args.len() > std_fn.max_args {
                        self.err(
                            0,
                            format!(
                                "wrong number of arguments to `{name}`: expected {}..={}, got {}",
                                std_fn.min_args,
                                std_fn.max_args,
                                args.len()
                            ),
                        );
                    }
                    return std_ret_ty(std_fn.ret);
                }
                if crate::stdmodel::is_diagnostic_std(name) {
                    for a in args {
                        self.check_expr(a, true);
                    }
                    self.err(
                        0,
                        format!(
                            "std function `{name}` is not modelled in pirbaba-ref \
                             Phase 2 (diagnostic stub, see docs/STD_FIDELITY.md)"
                        ),
                    );
                    return Ty::Any;
                }
                // enum variant constructor by bare name?
                for ed in &self.prog.enums {
                    if ed.variants.iter().any(|(v, _)| v == name) {
                        for a in args {
                            self.check_expr(a, true);
                        }
                        return Ty::Named(ed.name.clone());
                    }
                }
                // closure variable?
                if let Some(v) = self.lookup(name) {
                    if v.ty == Ty::Fn || v.ty == Ty::Any {
                        for a in args {
                            self.check_expr(a, true);
                        }
                        return Ty::Any;
                    }
                }
                self.err(0, format!("unknown function `{name}`"));
                for a in args {
                    self.check_expr(a, true);
                }
                Ty::Any
            }
            Expr::Path(parts) => {
                // Namespace alias: `h::name(...)` / `h::Type::assoc(...)`
                // resolve to the spliced globals.
                if parts.len() >= 2
                    && self
                        .prog
                        .namespace_aliases
                        .iter()
                        .any(|(alias, _)| alias == &parts[0])
                {
                    let rest: Vec<String> = parts[1..].to_vec();
                    if rest.len() == 1 {
                        let callee = Expr::Name(rest[0].clone());
                        return self.check_call_inner(&callee, args);
                    }
                    let callee = Expr::Path(rest);
                    return self.check_call_inner(&callee, args);
                }
                if parts.len() == 2 {
                    // Enum::Variant(payload)
                    if let Some(ed) = self.prog.enums.iter().find(|e| e.name == parts[0]) {
                        if ed.variants.iter().any(|(v, _)| v == &parts[1]) {
                            for a in args {
                                self.check_expr(a, true);
                            }
                            return Ty::Named(parts[0].clone());
                        }
                        self.err(
                            0,
                            format!("enum `{}` has no variant `{}`", parts[0], parts[1]),
                        );
                    }
                    // Type::assoc(...)
                    if let Some(m) = self
                        .methods
                        .get(&(parts[0].clone(), parts[1].clone()))
                        .copied()
                    {
                        self.check_call_args(&m.params, args, m.line, &parts[1]);
                        return self.resolve_ty(&m.ret);
                    }
                }
                for a in args {
                    self.check_expr(a, true);
                }
                Ty::Any
            }
            _ => {
                self.check_expr(callee, false);
                for a in args {
                    self.check_expr(a, true);
                }
                Ty::Any
            }
        }
    }
}

/// Conservative name-mention scan for last-use borrow release.
fn stmt_mentions(stmt: &Stmt, name: &str) -> bool {
    match stmt {
        Stmt::Let {
            pat,
            init,
            else_block,
            ..
        } => {
            pattern_mentions(pat, name)
                || init.as_ref().is_some_and(|e| expr_mentions(e, name))
                || else_block
                    .as_ref()
                    .is_some_and(|b| b.iter().any(|s| stmt_mentions(s, name)))
        }
        Stmt::Assign { target, value, .. } => {
            expr_mentions(target, name) || expr_mentions(value, name)
        }
        Stmt::Expr(e) | Stmt::Defer(e) => expr_mentions(e, name),
        Stmt::Return(value, _) => value.as_ref().is_some_and(|e| expr_mentions(e, name)),
        Stmt::Break | Stmt::Continue => false,
        Stmt::Block(stmts) => stmts.iter().any(|s| stmt_mentions(s, name)),
    }
}

fn pattern_mentions(pat: &Pattern, name: &str) -> bool {
    match pat {
        Pattern::Wildcard => false,
        Pattern::Binding(n, _) => n == name,
        Pattern::Literal(e) => expr_mentions(e, name),
        Pattern::Ctor(_, subs) | Pattern::Tuple(subs) => {
            subs.iter().any(|p| pattern_mentions(p, name))
        }
    }
}

fn expr_mentions(e: &Expr, name: &str) -> bool {
    match e {
        Expr::Name(n) => n == name,
        Expr::Path(parts) => parts.iter().any(|p| p == name),
        Expr::Call(f, args) => {
            expr_mentions(f, name) || args.iter().any(|a| expr_mentions(a, name))
        }
        Expr::Method(recv, _, args) => {
            expr_mentions(recv, name) || args.iter().any(|a| expr_mentions(a, name))
        }
        Expr::Field(base, _) | Expr::Unary(_, base) | Expr::Ref(base, _) | Expr::Try(base) => {
            expr_mentions(base, name)
        }
        Expr::Index(base, idx) => expr_mentions(base, name) || expr_mentions(idx, name),
        Expr::Binary(_, l, r) | Expr::Range(l, r, _) => {
            expr_mentions(l, name) || expr_mentions(r, name)
        }
        Expr::StructLit(_, fields) => fields.iter().any(|(_, v)| expr_mentions(v, name)),
        Expr::ArrayLit(elems) | Expr::TupleLit(elems) => {
            elems.iter().any(|x| expr_mentions(x, name))
        }
        Expr::ArrayRepeat(v, _) => expr_mentions(v, name),
        Expr::If { cond, then, els } => {
            expr_mentions(cond, name)
                || then.iter().any(|s| stmt_mentions(s, name))
                || els
                    .as_ref()
                    .is_some_and(|b| b.iter().any(|s| stmt_mentions(s, name)))
        }
        Expr::While { cond, body } => {
            expr_mentions(cond, name) || body.iter().any(|s| stmt_mentions(s, name))
        }
        Expr::For { iter, body, .. } => {
            expr_mentions(iter, name) || body.iter().any(|s| stmt_mentions(s, name))
        }
        Expr::Match { scrut, arms } => {
            expr_mentions(scrut, name)
                || arms.iter().any(|(pat, guard, body)| {
                    pattern_mentions(pat, name)
                        || guard.as_ref().is_some_and(|g| expr_mentions(g, name))
                        || body.iter().any(|s| stmt_mentions(s, name))
                })
        }
        Expr::Block(stmts) | Expr::Unsafe(stmts) => stmts.iter().any(|s| stmt_mentions(s, name)),
        Expr::Closure { body, .. } => body.iter().any(|s| stmt_mentions(s, name)),
        Expr::Cast(_, x) => expr_mentions(x, name),
        Expr::MacroCall(_, toks) => toks
            .iter()
            .any(|t| matches!(&t.tok, crate::lexer::Tok::Ident(n) if n == name)),
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::Str(_)
        | Expr::Char(_)
        | Expr::Unit => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_source;

    fn errors(src: &str) -> Vec<Diag> {
        let prog = parse_source(src).expect("parse");
        check(&prog)
    }

    #[test]
    fn accepts_core_program() {
        let src = "fn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n-1) + fib(n-2); }
                   fn main() -> i64 { let mut s: i64 = 0; let mut i: i64 = 0;
                     while i < 10 { s = s + i; i = i + 1; } return fib(10); }";
        assert!(errors(src).is_empty(), "{:?}", errors(src));
    }

    #[test]
    fn rejects_type_mismatch_immutable_move_borrow() {
        assert!(!errors("fn main() -> i64 { let x: i64 = true; return x; }").is_empty());
        assert!(!errors("fn main() -> i64 { let x: i64 = 1; x = 2; return x; }").is_empty());
        let mv = "struct P { x: i64 } fn main() -> i64 { let p: P = P { x: 1 }; let q: P = p; return p.x; }";
        assert!(!errors(mv).is_empty());
        let borrow = "fn main() -> i64 { let mut x: i64 = 1; let r: &i64 = &x; let m: &mut i64 = &mut x; return *r; }";
        assert!(!errors(borrow).is_empty());
    }

    #[test]
    fn std_surface_accepts_and_diagnostic_families_reject() {
        let ok = "use std; fn main() -> i64 {
          let mut m: Map<i64, i64> = map_new::<i64, i64>();
          let a: i64 = map_init(&mut m);
          let put: bool = map_put(&mut m, 7, 42);
          let mut s: String = string_new();
          let pushed: bool = string_push_str(&mut s, \"pirbaba\");
          let root: f64 = math_sqrt(144.0);
          let has: bool = env_has(\"HOME\");
          return map_len(&m) + string_len(&s); }";
        assert!(errors(ok).is_empty(), "{:?}", errors(ok));
        // Banglish spellings canonicalise to the same std model.
        let banglish = "byabohar std; kaj mul() -> songkhya {
          dhoro bodlano v: vektor<songkhya> = vektor_notun::<songkhya>();
          dhoro p: songkhya = vektor_dhokao(&bodlano v, 42);
          ferot vektor_doirgho(&v); }";
        assert!(errors(banglish).is_empty(), "{:?}", errors(banglish));
        // Unmodelled families reject with an explicit diagnostic,
        // never a silent accept.
        for src in [
            "use std; fn main() -> i64 { return json_parse(\"{}\"); }",
            "use std; fn main() -> i64 { return sqlite_exec(0, \"x\"); }",
            "use std; fn main() -> i64 { return tls_connect(0); }",
            "use std; fn main() -> i64 { return regex_new(\"x\"); }",
            "use std; fn main() -> i64 { return http_get(\"x\"); }",
        ] {
            let errs = errors(src);
            assert!(
                errs.iter().any(|e| e.msg.contains("not modelled")),
                "{src}: {errs:?}"
            );
        }
        // Wrong arity on a modelled std function still rejects.
        assert!(!errors("use std; fn main() -> i64 { return vec_len(); }").is_empty());
        // Undocumented inventions are not accepted as std.
        assert!(!errors("use std; fn main() -> i64 { return vec_sort(0); }").is_empty());
    }

    #[test]
    fn async_accept_and_rejects() {
        let ok = "async fn add_later(x: i64) -> i64 { let y: i64 = await ready_task(x + 1); return y * 2; }
                  fn main() -> i64 {
                    let fut: Future<i64> = add_later(10);
                    let c: i64 = block_on(fut);
                    let t: Task<i64> = spawn_task(add_later(1));
                    return c + block_on(t);
                  }";
        assert!(errors(ok).is_empty(), "{:?}", errors(ok));
        // await outside async
        assert!(!errors(
            "async fn f() -> i64 { return 1; } fn main() -> i64 { return await f(); }"
        )
        .is_empty());
        // non-scalar async param / return, too many params, async method
        assert!(!errors(
            "async fn f(x: &i64) -> i64 { return *x; } fn main() -> i64 { return 0; }"
        )
        .is_empty());
        assert!(!errors(
            "struct S { x: i64 } async fn f() -> S { return S { x: 1 }; } fn main() -> i64 { return 0; }"
        )
        .is_empty());
        assert!(!errors(
            "async fn f(a: i64, b: i64, c: i64, d: i64, e: i64, g: i64, h: i64) -> i64 { return a; } fn main() -> i64 { return 0; }"
        )
        .is_empty());
        // borrow live across await, used afterwards
        assert!(!errors(
            "async fn f() -> i64 { let mut x: i64 = 1; let r: &i64 = &x; let y: i64 = await ready_task(1); return *r + y; }
             fn main() -> i64 { return block_on(f()); }"
        )
        .is_empty());
        // block_on / spawn_task / select type errors
        assert!(!errors("fn main() -> i64 { return block_on(1); }").is_empty());
        assert!(!errors(
            "async fn f() -> i64 { return 1; } fn main() -> i64 { let t: Task<i64> = spawn_task(f()); let u: Task<i64> = spawn_task(t); return block_on(u); }"
        )
        .is_empty());
        assert!(!errors(
            "fn main() -> i64 { return block_on(select2(ready_task(1), ready_task(true))); }"
        )
        .is_empty());
        // Future in a struct field
        assert!(!errors("struct S { f: Future<i64> } fn main() -> i64 { return 0; }").is_empty());
        // use-after-move of a Future (non-Copy)
        assert!(!errors(
            "async fn f() -> i64 { return 1; } fn main() -> i64 { let fut: Future<i64> = f(); let a: i64 = block_on(fut); return block_on(fut); }"
        )
        .is_empty());
    }

    #[test]
    fn dyn_accept_and_rejects() {
        let ok = "trait Shape { fn area(&self) -> i64; fn grow(&mut self) -> i64; }
                  struct Square { side: i64 }
                  struct Rect { w: i64, h: i64 }
                  impl Shape for Square {
                    fn area(&self) -> i64 { return self.side * self.side; }
                    fn grow(&mut self) -> i64 { self.side = self.side + 1; return self.side; }
                  }
                  impl Shape for Rect {
                    fn area(&self) -> i64 { return self.w * self.h; }
                    fn grow(&mut self) -> i64 { self.w = self.w + 1; return self.w; }
                  }
                  fn total(d: &dyn Shape) -> i64 { return d.area(); }
                  fn main() -> i64 {
                    let mut sq: Square = Square { side: 5 };
                    let mut rc: Rect = Rect { w: 3, h: 4 };
                    let d: &dyn Shape = &sq;
                    let mut t: i64 = d.area() + total(&rc);
                    let e: &mut dyn Shape = &mut sq;
                    t = t + e.grow();
                    return t;
                  }";
        assert!(errors(ok).is_empty(), "{:?}", errors(ok));
        // no impl -> coercion rejected
        assert!(!errors(
            "trait Shape { fn area(&self) -> i64; }
             struct Square { side: i64 }
             fn main() -> i64 { let sq: Square = Square { side: 5 }; let d: &dyn Shape = &sq; return d.area(); }"
        )
        .is_empty());
        // bare dyn, dyn field, &mut method through &dyn, unknown dyn method
        assert!(!errors(
            "trait Shape { fn area(&self) -> i64; }
             struct Square { side: i64 }
             impl Shape for Square { fn area(&self) -> i64 { return self.side; } }
             fn main() -> i64 { let sq: Square = Square { side: 5 }; let d: dyn Shape = &sq; return 0; }"
        )
        .is_empty());
        assert!(!errors(
            "trait Shape { fn area(&self) -> i64; } struct S { d: &dyn Shape } fn main() -> i64 { return 0; }"
        )
        .is_empty());
        assert!(!errors(
            "trait Shape { fn grow(&mut self) -> i64; }
             struct Square { side: i64 }
             impl Shape for Square { fn grow(&mut self) -> i64 { return self.side; } }
             fn main() -> i64 { let mut sq: Square = Square { side: 5 }; let d: &dyn Shape = &sq; return d.grow(); }"
        )
        .is_empty());
        // object safety: generic method / associated type / by-value self
        assert!(!errors(
            "trait T { fn get<U>(&self, x: U) -> i64; }
             fn f(d: &dyn T) -> i64 { return 0; } fn main() -> i64 { return 0; }"
        )
        .is_empty());
        assert!(!errors(
            "trait T { type Item; fn get(&self) -> i64; }
             fn f(d: &dyn T) -> i64 { return d.get(); } fn main() -> i64 { return 0; }"
        )
        .is_empty());
        // impl missing a trait method; duplicate fn (collision)
        assert!(!errors(
            "trait Shape { fn area(&self) -> i64; fn grow(&mut self) -> i64; }
             struct Square { side: i64 }
             impl Shape for Square { fn area(&self) -> i64 { return self.side; } }
             fn main() -> i64 { return 0; }"
        )
        .is_empty());
        assert!(!errors(
            "fn f() -> i64 { return 1; } fn f() -> i64 { return 2; } fn main() -> i64 { return f(); }"
        )
        .is_empty());
    }
}
