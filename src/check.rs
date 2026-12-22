//! Checker: name resolution, core type checking, and a borrow/move
//! model. This is the oracle side of the borrow certificate: its
//! accept/reject decisions are comparable to Pirbaba's, and every
//! divergence found by the differential harness is classified as a
//! Pirbaba bug, a reference bug, or a spec ambiguity.
//!
//! Phase 1 model limits (documented, not hidden): borrow liveness is
//! block-scoped (no NLL last-use release, no CFG joins), lifetimes are
//! not solved, generics are erased, trait bounds are not verified.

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
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    Array(Box<Ty>),
    Tuple(Vec<Ty>),
    Ref(Box<Ty>, bool),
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
            Ty::Option(t) => format!("Option<{}>", t.show()),
            Ty::Result(a, b) => format!("Result<{}, {}>", a.show(), b.show()),
            Ty::Array(t) => format!("[{}]", t.show()),
            Ty::Tuple(ts) => {
                let inner: Vec<String> = ts.iter().map(|t| t.show()).collect();
                format!("({})", inner.join(", "))
            }
            Ty::Ref(t, m) => format!("&{}{}", if *m { "mut " } else { "" }, t.show()),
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
        match (self, other) {
            (Ty::Option(a), Ty::Option(b)) => a.compatible(b),
            (Ty::Result(a, b), Ty::Result(c, d)) => a.compatible(c) && b.compatible(d),
            (Ty::Array(a), Ty::Array(b)) => a.compatible(b),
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
            } else {
                Ty::Ref(Box::new(resolve(t, aliases, depth + 1)), *m)
            }
        }
        Type::Slice(t, _) => Ty::Array(Box::new(resolve(t, aliases, depth + 1))),
        Type::Array(t, _) => Ty::Array(Box::new(resolve(t, aliases, depth + 1))),
        Type::Tuple(ts) => Ty::Tuple(ts.iter().map(|t| resolve(t, aliases, depth + 1)).collect()),
        Type::Fn(_, _) => Ty::Fn,
        Type::Dyn(n) => Ty::Named(n.clone()),
        Type::Ptr(_, _) => Ty::I64,
        Type::Unit => Ty::Unit,
        Type::Unknown => Ty::Any,
    }
}

/// Builtin / std names the reference knows about (Phase 1 subset).
/// Arity range (min, max); usize::MAX = variadic.
pub fn builtin_arity(name: &str) -> Option<(usize, usize)> {
    Some(match name {
        "print" | "println" | "eprint" | "eprintln" => (0, 1),
        "print_i64" | "println_i64" | "print_f64" | "println_f64" | "print_bool"
        | "println_bool" => (1, 1),
        "panic" => (0, 1),
        "cast" => (1, 1),
        "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "wrapping_shl" | "wrapping_shr"
        | "checked_add" | "checked_sub" | "checked_mul" => (2, 2),
        "wrapping_neg" => (1, 1),
        "string_new" => (0, 0),
        "string_push" | "string_push_str" | "string_push_char" => (2, 2),
        "string_len" | "string_as_str" | "string_slice" | "str_len" => (1, 1),
        "vec_new" => (0, 0),
        "vec_push" | "vec_at" | "vec_set" => (2, 3),
        "vec_len" | "vec_pop" | "vec_free" | "vec_slice" | "vec_init" => (1, 1),
        "vec_get" => (2, 2),
        "parse_i64" | "parse_f64" => (1, 1),
        "char_code" | "char_of" | "char_from_code" => (1, 1),
        "f64_bits" | "bits_f64" => (1, 1),
        "forget" => (1, 1),
        "argc" => (0, 0),
        "arg" => (1, 1),
        _ => return None,
    })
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
    pub errors: Vec<Diag>,
}

pub fn check(prog: &Program) -> Vec<Diag> {
    let mut aliases = HashMap::new();
    for (n, t) in &prog.aliases {
        aliases.insert(n.clone(), t.clone());
    }
    let mut fns = HashMap::new();
    for f in &prog.fns {
        fns.insert(f.name.clone(), f);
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
        errors: Vec::new(),
    };
    for (name, ty, value) in &prog.consts {
        let t = resolve(ty, &ck.aliases, 0);
        ck.check_expr(value, false);
        ck.declare(name, t, false, None);
    }
    let all_fns: Vec<&FnDecl> = prog
        .fns
        .iter()
        .chain(prog.impls.iter().flat_map(|i| i.methods.iter()))
        .chain(prog.traits.iter().flat_map(|t| t.methods.iter()))
        .collect();
    for f in all_fns {
        ck.check_fn(f);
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

    fn check_fn(&mut self, f: &FnDecl) {
        let body = match &f.body {
            Some(b) => b,
            None => return,
        };
        self.ret_ty = resolve(&f.ret, &self.aliases, 0);
        self.push_scope();
        for p in &f.params {
            let ty = if p.is_self {
                Ty::Any
            } else {
                resolve(&p.ty, &self.aliases, 0)
            };
            self.declare(&p.name, ty, p.mutable, None);
        }
        self.check_block(body);
        self.pop_scope();
    }

    fn check_block(&mut self, stmts: &[Stmt]) {
        self.push_scope();
        for s in stmts {
            self.check_stmt(s);
        }
        self.pop_scope();
    }

    fn bind_pattern(&mut self, pat: &Pattern, ty: &Ty, line: usize) {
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
                        .map(|t| resolve(&t, &self.aliases, 0))
                        .unwrap_or(Ty::Any),
                    _ => Ty::Any,
                };
                for sub in subs {
                    self.bind_pattern(sub, &inner, line);
                }
            }
            Pattern::Tuple(subs) => {
                let elems = match ty {
                    Ty::Tuple(ts) => ts.clone(),
                    _ => vec![Ty::Any; subs.len()],
                };
                for (sub, t) in subs.iter().zip(elems.iter()) {
                    self.bind_pattern(sub, t, line);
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
                let declared = ty.as_ref().map(|t| resolve(t, &self.aliases, 0));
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
                    if !d.compatible(&init_ty) {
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
                                if !v.mutable
                                    && !matches!(v.ty, Ty::Ref(_, true))
                                {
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
                                if op == "=" && !v.ty.compatible(&value_ty) {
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
                                    self.err(
                                        *line,
                                        format!("struct `{n}` has no field `{field}`"),
                                    );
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
                    if !self.ret_ty.compatible(&t) {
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
                self.check_expr(e, false);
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
        if self.fns.contains_key(name) {
            return Ty::Fn;
        }
        if name == "None" {
            return Ty::Option(Box::new(Ty::Any));
        }
        if builtin_arity(name).is_some() {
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
            let pt = resolve(&p.ty, &self.aliases, 0);
            if !pt.compatible(&at) {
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
                let type_name = match &recv_ty {
                    Ty::Named(n) => n.clone(),
                    Ty::Ref(t, _) => match &**t {
                        Ty::Named(n) => n.clone(),
                        _ => String::new(),
                    },
                    Ty::StringT => "String".to_string(),
                    Ty::Array(_) => "Vec".to_string(),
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
                        resolve(&m.ret, &self.aliases, 0)
                    }
                    None => {
                        for a in args {
                            self.check_expr(a, true);
                        }
                        // std methods on String/Vec/str are permissive in Phase 1
                        if matches!(type_name.as_str(), "String" | "Vec" | "str" | "") {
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
                            return resolve(ft, &self.aliases, 0);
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
                        if (lt != Ty::Bool && lt != Ty::Any)
                            || (rt != Ty::Bool && rt != Ty::Any)
                        {
                            self.err(0, format!("`{op}` needs bool operands"));
                        }
                        Ty::Bool
                    }
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        if !lt.compatible(&rt) {
                            self.err(
                                0,
                                format!(
                                    "cannot compare {} with {}",
                                    lt.show(),
                                    rt.show()
                                ),
                            );
                        }
                        Ty::Bool
                    }
                    "+" | "-" | "*" | "/" | "%" => {
                        if lt == Ty::F64 || rt == Ty::F64 {
                            if lt != Ty::F64 && lt != Ty::Any
                                || rt != Ty::F64 && rt != Ty::Any
                            {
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
                    "await" => t,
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
                                self.err(
                                    0,
                                    format!("cannot borrow immutable `{n}` as mutable"),
                                );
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
                                    let dt = resolve(fty, &self.aliases, 0);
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
                self.check_block(body);
                self.loop_depth -= 1;
                Ty::Unit
            }
            Expr::For { var, iter, body } => {
                self.check_expr(iter, false);
                self.push_scope();
                self.declare(var, Ty::I64, false, None);
                self.loop_depth += 1;
                for s in body {
                    self.check_stmt(s);
                }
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
                    for s in body {
                        self.check_stmt(s);
                    }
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
                self.push_scope();
                for p in params {
                    let t = resolve(&p.ty, &self.aliases, 0);
                    self.declare(&p.name, t, p.mutable, None);
                }
                for s in body {
                    self.check_stmt(s);
                }
                self.pop_scope();
                let _ = ret;
                Ty::Fn
            }
            Expr::Cast(ty, x) => {
                self.check_expr(x, false);
                resolve(ty, &self.aliases, 0)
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
                Pattern::Ctor(name, _) => Some(
                    name.rsplit("::").next().unwrap_or(name).to_string(),
                ),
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
                    return resolve(&f.ret, &self.aliases, 0);
                }
                if let Some((min, max)) = builtin_arity(name) {
                    if args.len() < min || args.len() > max {
                        self.err(
                            0,
                            format!(
                                "wrong number of arguments to `{name}`: expected {min}..={max}, got {}",
                                args.len()
                            ),
                        );
                    }
                    for a in args {
                        self.check_expr(a, true);
                    }
                    return match name.as_str() {
                        "checked_add" | "checked_sub" | "checked_mul" | "parse_i64"
                        | "parse_f64" | "char_from_code" => {
                            Ty::Option(Box::new(Ty::I64))
                        }
                        "string_new" => Ty::StringT,
                        "vec_new" => Ty::Array(Box::new(Ty::Any)),
                        "argc" | "string_len" | "vec_len" | "char_code" | "print" | "println"
                        | "eprint" | "eprintln" | "print_i64" | "println_i64"
                        | "print_f64" | "println_f64" | "print_bool" | "println_bool"
                        | "vec_init" | "vec_push" | "vec_free" => Ty::I64,
                        "vec_get" => Ty::Option(Box::new(Ty::Any)),
                        _ => Ty::Any,
                    };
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
                        return resolve(&m.ret, &self.aliases, 0);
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
}
