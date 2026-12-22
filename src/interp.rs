//! Tree-walking interpreter for the core subset.
//! Deterministic, step-limited, never panics on checked programs;
//! runtime traps (overflow, bounds, division by zero) mirror
//! Pirbaba's exit-101 trap semantics as `Trap` errors.
//!
//! Async model (Phase 2 A1, LANGUAGE.md section 8a): calling an
//! async fn is lazy — it captures scalar arguments into a `Future`
//! value and the body does not run until driven by `await` or
//! `block_on`. `spawn_task` enqueues the future on a FIFO ready
//! queue; spawned tasks run only at drive points (`block_on`,
//! `await` on a task, `await yield_task()`/`sleep_task(..)`, and
//! select rounds), each running depth-first to completion or to its
//! next drive point. This is deterministic, but it is not the
//! product's stackless ready-queue round-robin: exact interleaving
//! order at yield points can differ (see docs/ASYNC_DYN_MODULES.md
//! and corpus-probes/probe_yield_interleave.prr). `sleep_task` is
//! virtual time: it never blocks, drains ready tasks, and returns
//! its milliseconds. Cancellation is deep through the currently
//! awaited task and select arms; dropping a `Task`/`select` future
//! let-local cancels it; a cancelled task yields the `-1` sentinel
//! (all-ones word: `true` for bool, NaN bits for f64).

use crate::ast::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

pub type Cell = Rc<RefCell<Value>>;

#[derive(Clone)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Float(f64),
    Char(char),
    /// Byte string: Pirbaba `String`/`&str` hold bytes and may contain
    /// invalid UTF-8 (hence `str_utf8_valid` in std), so the reference
    /// models bytes, not Rust `String`.
    Str(Vec<u8>),
    Struct(String, Vec<(String, Cell)>),
    Enum(String, String, Option<Box<Value>>), // enum, variant, payload
    Array(Vec<Cell>),
    /// Map<K, V> with scalar keys; insertion-ordered entries.
    Map(Vec<(Value, Cell)>),
    /// Box holding i64 only; None = uninitialised/freed.
    Boxed(Option<i64>),
    /// Cell<T> interior-mutability cell.
    CellOf(Cell),
    Tuple(Vec<Value>),
    Ref(Cell),
    Closure {
        params: Vec<Param>,
        body: Vec<Stmt>,
        env: Vec<HashMap<String, Cell>>,
    },
    FnRef(String),
    /// `&dyn Trait` / `&mut dyn Trait`: concrete receiver cell plus
    /// the trait whose vtable dispatch uses.
    Dyn {
        trait_name: String,
        cell: Cell,
        mutable: bool,
    },
    Future(Box<FutureKind>),
    /// Index into the interpreter's task table.
    Task(usize),
    Unit,
}

#[derive(Clone)]
pub enum FutureKind {
    AsyncCall {
        name: String,
        args: Vec<Value>,
    },
    Ready(Value),
    Yield,
    Sleep(i64),
    /// select2/3/4: (id for forget/drop-cancel tracking, arms).
    Select(u64, Vec<Value>),
}

#[derive(Clone, Copy, PartialEq)]
enum ScalarKind {
    Int,
    Bool,
    Float,
    Char,
    Unit,
}

enum TaskStatus {
    Pending,
    Running,
    Ready(Value),
    Cancelled,
}

struct TaskState {
    future: Option<Value>,
    status: TaskStatus,
    kind: ScalarKind,
    cancel_requested: bool,
}

/// Internal unwind marker for a task cancelled while running; never
/// surfaces as a trap.
const CANCELLED_MARKER: &str = "\u{0}pirbaba-ref-cancelled";

impl Value {
    pub fn truthy(&self) -> bool {
        matches!(self, Value::Bool(true))
    }

    pub fn as_int(&self) -> i64 {
        match self {
            Value::Int(v) => *v,
            Value::Bool(b) => {
                if *b {
                    1
                } else {
                    0
                }
            }
            Value::Char(c) => *c as i64,
            Value::Ref(cell) => cell.borrow().as_int(),
            Value::Dyn { cell, .. } => cell.borrow().as_int(),
            _ => 0,
        }
    }

    pub fn as_float(&self) -> f64 {
        match self {
            Value::Float(v) => *v,
            Value::Int(v) => *v as f64,
            Value::Ref(cell) => cell.borrow().as_float(),
            Value::Dyn { cell, .. } => cell.borrow().as_float(),
            _ => 0.0,
        }
    }

    pub fn display(&self) -> String {
        match self {
            Value::Int(v) => v.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Float(v) => format_f64(*v),
            Value::Str(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            Value::Char(c) => c.to_string(),
            Value::Ref(cell) => cell.borrow().display(),
            Value::Unit => "()".to_string(),
            Value::Enum(_, variant, payload) => match payload {
                Some(p) => format!("{variant}({})", p.display()),
                None => variant.clone(),
            },
            Value::Struct(name, fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(n, c)| format!("{n}: {}", c.borrow().display()))
                    .collect();
                format!("{name} {{ {} }}", inner.join(", "))
            }
            Value::Array(elems) => {
                let inner: Vec<String> = elems.iter().map(|c| c.borrow().display()).collect();
                format!("[{}]", inner.join(", "))
            }
            Value::Tuple(elems) => {
                let inner: Vec<String> = elems.iter().map(|v| v.display()).collect();
                format!("({})", inner.join(", "))
            }
            Value::Map(entries) => {
                let inner: Vec<String> = entries
                    .iter()
                    .map(|(k, c)| format!("{}: {}", k.display(), c.borrow().display()))
                    .collect();
                format!("Map {{ {} }}", inner.join(", "))
            }
            Value::Boxed(v) => match v {
                Some(n) => format!("Box({n})"),
                None => "Box(empty)".to_string(),
            },
            Value::CellOf(cell) => cell.borrow().display(),
            Value::Closure { .. } | Value::FnRef(_) => "<fn>".to_string(),
            Value::Dyn { trait_name, .. } => format!("<dyn {trait_name}>"),
            Value::Future(_) => "<future>".to_string(),
            Value::Task(_) => "<task>".to_string(),
        }
    }
}

// Char is carried as a distinct variant via Int codepoint wrapper:
impl From<char> for Value {
    fn from(c: char) -> Self {
        Value::Char(c)
    }
}

pub enum Flow {
    Normal,
    Return(Value),
    Break,
    Continue,
    Trap(String),
}

pub struct Interp<'a> {
    prog: &'a Program,
    fns: HashMap<String, &'a FnDecl>,
    methods: HashMap<(String, String), &'a FnDecl>,
    /// (trait, concrete type, method) -> impl, for dyn dispatch.
    trait_methods: HashMap<(String, String, String), &'a FnDecl>,
    scopes: Vec<HashMap<String, Cell>>,
    pub stdout: String,
    steps: u64,
    max_steps: u64,
    depth: usize,
    defers: Vec<Vec<Expr>>,
    pending: Option<Flow>,
    /// Deterministic test environment: empty base plus the overlay
    /// maintained by env_set/env_remove (name -> value, None =
    /// removed tombstone). Host environ is never read.
    env_overlay: Vec<(String, Option<Vec<u8>>)>,
    env_gen: i64,
    tasks: Vec<Rc<RefCell<TaskState>>>,
    ready_queue: VecDeque<usize>,
    current_tasks: Vec<usize>,
    awaiting: HashMap<usize, usize>,
    detached_tasks: Vec<usize>,
    detached_selects: Vec<u64>,
    next_select_id: u64,
}

const MAX_STEPS: u64 = 20_000_000;
const MAX_DEPTH: usize = 2000;

pub struct RunResult {
    pub exit_code: i64,
    pub stdout: String,
    pub trap: Option<String>,
}

pub fn run(prog: &Program) -> RunResult {
    run_with_step_limit(prog, MAX_STEPS)
}

/// Like [`run`], with a caller-chosen step limit. Parser fuzzing
/// uses a small limit so a mutated program that deletes its loop
/// increment traps quickly instead of burning the full budget.
pub fn run_with_step_limit(prog: &Program, max_steps: u64) -> RunResult {
    let mut fns = HashMap::new();
    for f in &prog.fns {
        // A definition wins over a `decl` forward declaration.
        if f.body.is_some() || !fns.contains_key(&f.name) {
            fns.insert(f.name.clone(), f);
        }
    }
    let mut methods = HashMap::new();
    let mut trait_methods = HashMap::new();
    for im in &prog.impls {
        for m in &im.methods {
            methods.insert((im.type_name.clone(), m.name.clone()), m);
            if let Some(trait_name) = &im.trait_name {
                trait_methods.insert(
                    (trait_name.clone(), im.type_name.clone(), m.name.clone()),
                    m,
                );
            }
        }
    }
    for tr in &prog.traits {
        for m in &tr.methods {
            if m.body.is_some() {
                methods
                    .entry(("*".to_string(), m.name.clone()))
                    .or_insert(m);
            }
        }
    }
    let mut interp = Interp {
        prog,
        fns,
        methods,
        trait_methods,
        scopes: vec![HashMap::new()],
        stdout: String::new(),
        steps: 0,
        max_steps,
        depth: 0,
        defers: Vec::new(),
        pending: None,
        env_overlay: Vec::new(),
        env_gen: 0,
        tasks: Vec::new(),
        ready_queue: VecDeque::new(),
        current_tasks: Vec::new(),
        awaiting: HashMap::new(),
        detached_tasks: Vec::new(),
        detached_selects: Vec::new(),
        next_select_id: 0,
    };
    // consts
    for (name, _, value) in &prog.consts {
        match interp.eval(value) {
            Ok(v) => interp.declare(name, v),
            Err(msg) => {
                return RunResult {
                    exit_code: 101,
                    stdout: interp.stdout,
                    trap: Some(msg),
                }
            }
        }
    }
    let main = match interp.fns.get("main").copied() {
        Some(m) => m,
        None => {
            return RunResult {
                exit_code: 101,
                stdout: interp.stdout,
                trap: Some("no main/mul/মূল function".to_string()),
            }
        }
    };
    match interp.call_fn(main, Vec::new(), None) {
        Ok(v) => RunResult {
            exit_code: v.as_int(),
            stdout: interp.stdout,
            trap: None,
        },
        Err(msg) => RunResult {
            exit_code: 101,
            stdout: interp.stdout,
            trap: Some(msg),
        },
    }
}

impl<'a> Interp<'a> {
    fn step(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > self.max_steps {
            return Err("step limit exceeded (possible infinite loop)".to_string());
        }
        Ok(())
    }

    fn declare(&mut self, name: &str, value: Value) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), Rc::new(RefCell::new(value)));
        }
    }

    fn declare_cell(&mut self, name: &str, cell: Cell) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), cell);
        }
    }

    fn lookup_cell(&self, name: &str) -> Option<Cell> {
        self.scopes.iter().rev().find_map(|s| s.get(name).cloned())
    }

    /// Dyn coercion at a typed boundary (let/assignment/argument/
    /// return): wrap a concrete `&T`/`&mut T` (or rewrap an existing
    /// dyn value for a supertrait) as `&dyn Trait`.
    fn coerce_value(&self, value: Value, ty: &Type) -> Value {
        self.coerce_value_depth(value, ty, 0)
    }

    fn coerce_value_depth(&self, value: Value, ty: &Type, depth: usize) -> Value {
        if depth > 32 {
            return value;
        }
        match ty {
            Type::Ref(inner, mutable) => match &**inner {
                Type::Dyn(trait_name) => match value {
                    Value::Dyn { cell, .. } => Value::Dyn {
                        trait_name: trait_name.clone(),
                        cell: unwrap_dyn_cell(&cell),
                        mutable: *mutable,
                    },
                    Value::Ref(cell) => Value::Dyn {
                        trait_name: trait_name.clone(),
                        cell: unwrap_dyn_cell(&cell),
                        mutable: *mutable,
                    },
                    other => other,
                },
                _ => value,
            },
            Type::Named(name, args) if args.is_empty() => {
                if let Some((_, target)) = self.prog.aliases.iter().find(|(n, _)| n == name) {
                    let target = target.clone();
                    return self.coerce_value_depth(value, &target, depth + 1);
                }
                value
            }
            _ => value,
        }
    }

    fn coerce_args(&self, params: &[Param], args: Vec<Value>) -> Vec<Value> {
        let expected: Vec<&Param> = params.iter().filter(|p| !p.is_self).collect();
        args.into_iter()
            .enumerate()
            .map(|(i, v)| match expected.get(i) {
                Some(p) => self.coerce_value(v, &p.ty),
                None => v,
            })
            .collect()
    }

    fn call_fn(
        &mut self,
        f: &'a FnDecl,
        args: Vec<Value>,
        receiver: Option<Cell>,
    ) -> Result<Value, String> {
        if self.depth >= MAX_DEPTH {
            return Err("call depth limit exceeded (stack overflow guard)".to_string());
        }
        let body = match &f.body {
            Some(b) => b.clone(),
            None => return Err(format!("function `{}` has no body", f.name)),
        };
        self.depth += 1;
        let saved_scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        // consts stay visible
        for (name, _, _) in &self.prog.consts {
            if let Some(cell) = saved_scopes.iter().rev().find_map(|s| s.get(name).cloned()) {
                self.declare_cell(name, cell);
            }
        }
        let mut arg_iter = args.into_iter();
        for p in &f.params {
            if p.is_self {
                if let Some(cell) = &receiver {
                    match p.self_ref {
                        Some(_) => self.declare("self", Value::Ref(cell.clone())),
                        None => {
                            let v = cell.borrow().clone();
                            self.declare("self", v);
                        }
                    }
                }
            } else {
                let v = arg_iter.next().unwrap_or(Value::Unit);
                self.declare(&p.name, v);
            }
        }
        self.defers.push(Vec::new());
        let flow = self.exec_block(&body);
        let deferred = self.defers.pop().unwrap_or_default();
        let mut result = match flow {
            Flow::Return(v) => Ok(v),
            Flow::Normal => Ok(Value::Unit),
            Flow::Break | Flow::Continue => Ok(Value::Unit),
            Flow::Trap(msg) => Err(msg),
        };
        for d in deferred.iter().rev() {
            if let Err(msg) = self.eval(d) {
                if result.is_ok() {
                    result = Err(msg);
                }
            }
        }
        self.scopes = saved_scopes;
        self.depth -= 1;
        result.map(|v| self.coerce_value(v, &f.ret))
    }

    fn exec_block(&mut self, stmts: &[Stmt]) -> Flow {
        self.scopes.push(HashMap::new());
        self.defers.push(Vec::new());
        let mut flow = Flow::Normal;
        for stmt in stmts {
            flow = self.exec_stmt(stmt);
            if !matches!(flow, Flow::Normal) {
                break;
            }
        }
        let deferred = self.defers.pop().unwrap_or_default();
        for d in deferred.iter().rev() {
            if let Err(msg) = self.eval(d) {
                if matches!(flow, Flow::Normal) {
                    flow = Flow::Trap(msg);
                }
            }
        }
        // Dropping a Future/Task let-local cancels it deeply, unless
        // it was moved out (returned, or aliased in an outer scope)
        // or detached with forget().
        let protected: Vec<Value> = match &flow {
            Flow::Return(v) => vec![v.clone()],
            _ => Vec::new(),
        };
        self.drop_cancel_scope(&protected);
        self.scopes.pop();
        flow
    }

    fn drop_cancel_scope(&mut self, protected: &[Value]) {
        let mut protected_ids: Vec<usize> = Vec::new();
        let mut protected_selects: Vec<u64> = Vec::new();
        for v in protected {
            collect_future_ids(v, &mut protected_ids, &mut protected_selects);
        }
        let scope_len = self.scopes.len();
        for scope in self.scopes.iter().take(scope_len.saturating_sub(1)) {
            for cell in scope.values() {
                let v = cell.borrow().clone();
                collect_future_ids(&v, &mut protected_ids, &mut protected_selects);
            }
        }
        let dropped: Vec<Value> = match self.scopes.last() {
            Some(scope) => scope.values().map(|c| c.borrow().clone()).collect(),
            None => Vec::new(),
        };
        for v in dropped {
            self.cancel_on_drop(&v, &protected_ids, &protected_selects);
        }
    }

    fn cancel_on_drop(
        &mut self,
        value: &Value,
        protected_ids: &[usize],
        protected_selects: &[u64],
    ) {
        match value {
            Value::Task(id) => {
                if !protected_ids.contains(id) && !self.detached_tasks.contains(id) {
                    self.cancel_task_id(*id);
                }
            }
            Value::Future(kind) => {
                if let FutureKind::Select(id, arms) = &**kind {
                    if !protected_selects.contains(id) && !self.detached_selects.contains(id) {
                        for arm in arms.clone() {
                            self.cancel_future_value(arm);
                        }
                    }
                }
                // A plain async future that was never driven simply
                // never runs; there is nothing to cancel yet.
            }
            _ => {}
        }
    }

    fn exec_stmt(&mut self, stmt: &Stmt) -> Flow {
        let flow = self.exec_stmt_inner(stmt);
        if matches!(flow, Flow::Normal) {
            if let Some(pending) = self.pending.take() {
                return pending;
            }
        }
        flow
    }

    fn exec_stmt_inner(&mut self, stmt: &Stmt) -> Flow {
        if let Err(msg) = self.step() {
            return Flow::Trap(msg);
        }
        match stmt {
            Stmt::Let { pat, ty, init, .. } => {
                let value = match init {
                    Some(e) => match self.eval(e) {
                        Ok(v) => v,
                        Err(msg) => return Flow::Trap(msg),
                    },
                    None => Value::Unit,
                };
                let value = match ty {
                    Some(t) => self.coerce_value(value, t),
                    None => value,
                };
                // Shadowing a Task/select local in the same scope
                // drops the old value: cancel it unless it is the
                // same handle being rebound.
                if let Pattern::Binding(name, _) = pat {
                    let old = self
                        .scopes
                        .last()
                        .and_then(|s| s.get(name))
                        .map(|c| c.borrow().clone());
                    if let Some(old) = old {
                        if !same_future_handle(&old, &value) {
                            self.cancel_on_drop(&old, &[], &[]);
                        }
                    }
                }
                self.bind_pattern(pat, value);
                Flow::Normal
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let v = match self.eval(value) {
                    Ok(v) => v,
                    Err(msg) => return Flow::Trap(msg),
                };
                let v = if op == "=" {
                    v
                } else {
                    let cur = match self.eval(target) {
                        Ok(c) => c,
                        Err(msg) => return Flow::Trap(msg),
                    };
                    let binop = &op[..1];
                    match self.arith(binop, &cur, &v) {
                        Ok(r) => r,
                        Err(msg) => return Flow::Trap(msg),
                    }
                };
                match self.assign(target, v) {
                    Ok(()) => Flow::Normal,
                    Err(msg) => Flow::Trap(msg),
                }
            }
            Stmt::Expr(e) => match self.eval(e) {
                Ok(_) => Flow::Normal,
                Err(msg) => Flow::Trap(msg),
            },
            Stmt::Return(value, _) => {
                let v = match value {
                    Some(e) => match self.eval(e) {
                        Ok(v) => v,
                        Err(msg) => return Flow::Trap(msg),
                    },
                    None => Value::Unit,
                };
                Flow::Return(v)
            }
            Stmt::Break => Flow::Break,
            Stmt::Continue => Flow::Continue,
            Stmt::Defer(e) => {
                if let Some(top) = self.defers.last_mut() {
                    top.push(e.clone());
                }
                Flow::Normal
            }
            Stmt::Block(stmts) => self.exec_block(stmts),
        }
    }

    fn bind_pattern(&mut self, pat: &Pattern, value: Value) {
        match pat {
            Pattern::Wildcard | Pattern::Literal(_) => {}
            Pattern::Binding(name, _) => self.declare(name, value),
            Pattern::Ctor(_, subs) => {
                let payload = match &value {
                    Value::Enum(_, _, Some(p)) => (**p).clone(),
                    _ => Value::Unit,
                };
                for sub in subs {
                    self.bind_pattern(sub, payload.clone());
                }
            }
            Pattern::Tuple(subs) => {
                let elems = match &value {
                    Value::Tuple(es) => es.clone(),
                    _ => vec![Value::Unit; subs.len()],
                };
                for (sub, v) in subs.iter().zip(elems) {
                    self.bind_pattern(sub, v);
                }
            }
        }
    }

    fn assign(&mut self, target: &Expr, value: Value) -> Result<(), String> {
        match target {
            Expr::Name(name) => {
                if let Some(cell) = self.lookup_cell(name) {
                    // write through &mut holder (CL27 bare assignment)
                    let is_ref = matches!(&*cell.borrow(), Value::Ref(_));
                    if is_ref {
                        if let Value::Ref(inner) = &*cell.borrow() {
                            *inner.borrow_mut() = value;
                            return Ok(());
                        }
                    }
                    let old = cell.borrow().clone();
                    // Assignment to a &dyn variable coerces the new
                    // concrete reference to the same trait object.
                    let value = match (&old, &value) {
                        (
                            Value::Dyn {
                                trait_name,
                                mutable,
                                ..
                            },
                            Value::Ref(new_cell),
                        ) => Value::Dyn {
                            trait_name: trait_name.clone(),
                            cell: unwrap_dyn_cell(new_cell),
                            mutable: *mutable,
                        },
                        _ => value,
                    };
                    // Overwriting a Task/select local drops it.
                    if !same_future_handle(&old, &value) {
                        self.cancel_on_drop(&old, &[], &[]);
                    }
                    *cell.borrow_mut() = value;
                    Ok(())
                } else {
                    Err(format!("assignment to unknown name `{name}`"))
                }
            }
            Expr::Unary(op, inner) if op == "*" => {
                let v = self.eval(inner)?;
                match v {
                    Value::Ref(cell) => {
                        *cell.borrow_mut() = value;
                        Ok(())
                    }
                    _ => Err("dereference assignment through non-reference".to_string()),
                }
            }
            Expr::Field(base, field) => {
                let cell = self.place_cell(base)?;
                let mut borrowed = cell.borrow_mut();
                match &mut *borrowed {
                    Value::Struct(_, fields) => {
                        if let Some((_, fcell)) = fields.iter().find(|(n, _)| n == field) {
                            *fcell.borrow_mut() = value;
                            Ok(())
                        } else {
                            Err(format!("no field `{field}`"))
                        }
                    }
                    Value::Ref(inner) => {
                        let inner = inner.clone();
                        drop(borrowed);
                        let mut b2 = inner.borrow_mut();
                        match &mut *b2 {
                            Value::Struct(_, fields) => {
                                if let Some((_, fcell)) = fields.iter().find(|(n, _)| n == field) {
                                    *fcell.borrow_mut() = value;
                                    Ok(())
                                } else {
                                    Err(format!("no field `{field}`"))
                                }
                            }
                            _ => Err("field assignment on non-struct".to_string()),
                        }
                    }
                    _ => Err("field assignment on non-struct".to_string()),
                }
            }
            Expr::Index(base, idx) => {
                let i = self.eval(idx)?.as_int();
                let cell = self.place_cell(base)?;
                let borrowed = cell.borrow();
                match &*borrowed {
                    Value::Array(elems) => {
                        if i < 0 || i as usize >= elems.len() {
                            return Err(format!("index {i} out of bounds"));
                        }
                        *elems[i as usize].borrow_mut() = value;
                        Ok(())
                    }
                    Value::Ref(inner) => {
                        let inner = inner.clone();
                        drop(borrowed);
                        let b2 = inner.borrow();
                        match &*b2 {
                            Value::Array(elems) => {
                                if i < 0 || i as usize >= elems.len() {
                                    return Err(format!("index {i} out of bounds"));
                                }
                                *elems[i as usize].borrow_mut() = value;
                                Ok(())
                            }
                            _ => Err("index assignment on non-array".to_string()),
                        }
                    }
                    _ => Err("index assignment on non-array".to_string()),
                }
            }
            _ => Err("invalid assignment target".to_string()),
        }
    }

    /// Cell for a place expression (variable, field, index, deref).
    fn place_cell(&mut self, e: &Expr) -> Result<Cell, String> {
        match e {
            Expr::Name(name) => self
                .lookup_cell(name)
                .ok_or_else(|| format!("unknown name `{name}`")),
            Expr::Field(base, field) => {
                let cell = self.place_cell(base)?;
                let borrowed = cell.borrow();
                match &*borrowed {
                    Value::Struct(_, fields) => fields
                        .iter()
                        .find(|(n, _)| n == field)
                        .map(|(_, c)| c.clone())
                        .ok_or_else(|| format!("no field `{field}`")),
                    Value::Ref(inner) => {
                        let inner = inner.clone();
                        drop(borrowed);
                        let b2 = inner.borrow();
                        match &*b2 {
                            Value::Struct(_, fields) => fields
                                .iter()
                                .find(|(n, _)| n == field)
                                .map(|(_, c)| c.clone())
                                .ok_or_else(|| format!("no field `{field}`")),
                            _ => Err("field access on non-struct".to_string()),
                        }
                    }
                    Value::Tuple(elems) => {
                        let idx: usize = field.parse().map_err(|_| "bad tuple lane".to_string())?;
                        elems
                            .get(idx)
                            .map(|v| Rc::new(RefCell::new(v.clone())))
                            .ok_or_else(|| "tuple lane out of range".to_string())
                    }
                    _ => Err("field access on non-struct".to_string()),
                }
            }
            Expr::Index(base, idx) => {
                let i = self.eval(idx)?.as_int();
                let cell = self.place_cell(base)?;
                let borrowed = cell.borrow();
                match &*borrowed {
                    Value::Array(elems) => {
                        if i < 0 || i as usize >= elems.len() {
                            Err(format!("index {i} out of bounds"))
                        } else {
                            Ok(elems[i as usize].clone())
                        }
                    }
                    Value::Ref(inner) => {
                        let inner = inner.clone();
                        drop(borrowed);
                        let b2 = inner.borrow();
                        match &*b2 {
                            Value::Array(elems) => {
                                if i < 0 || i as usize >= elems.len() {
                                    Err(format!("index {i} out of bounds"))
                                } else {
                                    Ok(elems[i as usize].clone())
                                }
                            }
                            _ => Err("index on non-array".to_string()),
                        }
                    }
                    _ => Err("index on non-array".to_string()),
                }
            }
            Expr::Unary(op, inner) if op == "*" => {
                let v = self.eval(inner)?;
                match v {
                    Value::Ref(cell) => Ok(cell),
                    _ => Err("dereference of non-reference".to_string()),
                }
            }
            _ => {
                let v = self.eval(e)?;
                Ok(Rc::new(RefCell::new(v)))
            }
        }
    }

    fn arith(&mut self, op: &str, l: &Value, r: &Value) -> Result<Value, String> {
        let l = deref(l);
        let r = deref(r);
        if matches!(l, Value::Float(_)) || matches!(r, Value::Float(_)) {
            let (a, b) = (l.as_float(), r.as_float());
            return Ok(Value::Float(match op {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                _ => return Err(format!("operator {op} not supported on f64")),
            }));
        }
        let (a, b) = (l.as_int(), r.as_int());
        let v = match op {
            "+" => a
                .checked_add(b)
                .ok_or_else(|| "arithmetic overflow trap".to_string())?,
            "-" => a
                .checked_sub(b)
                .ok_or_else(|| "arithmetic overflow trap".to_string())?,
            "*" => a
                .checked_mul(b)
                .ok_or_else(|| "arithmetic overflow trap".to_string())?,
            "/" => {
                if b == 0 {
                    return Err("division by zero trap".to_string());
                }
                a.checked_div(b)
                    .ok_or_else(|| "arithmetic overflow trap".to_string())?
            }
            "%" => {
                if b == 0 {
                    return Err("division by zero trap".to_string());
                }
                a.checked_rem(b)
                    .ok_or_else(|| "arithmetic overflow trap".to_string())?
            }
            "&" => a & b,
            "|" => a | b,
            "^" => a ^ b,
            "<<" => {
                if !(0..64).contains(&b) {
                    return Err("shift amount trap".to_string());
                }
                a << b
            }
            ">>" => {
                if !(0..64).contains(&b) {
                    return Err("shift amount trap".to_string());
                }
                a >> b
            }
            _ => return Err(format!("unknown operator {op}")),
        };
        Ok(Value::Int(v))
    }

    pub fn eval(&mut self, e: &Expr) -> Result<Value, String> {
        self.step()?;
        match e {
            Expr::Int(v) => Ok(Value::Int(*v)),
            Expr::Float(v) => Ok(Value::Float(*v)),
            Expr::Bool(b) => Ok(Value::Bool(*b)),
            Expr::Str(s) => Ok(Value::Str(s.clone().into_bytes())),
            Expr::Char(c) => Ok(Value::Char(*c)),
            Expr::Unit => Ok(Value::Unit),
            Expr::Name(name) => {
                if let Some(cell) = self.lookup_cell(name) {
                    let value = cell.borrow().clone();
                    Ok(value)
                } else if name == "None" {
                    Ok(Value::Enum("Option".to_string(), "None".to_string(), None))
                } else if let Some(f) = self.fns.get(name) {
                    if f.is_async {
                        Err(format!(
                            "async fn `{name}` cannot be used as a value; call it to get a Future"
                        ))
                    } else {
                        Ok(Value::FnRef(name.clone()))
                    }
                } else {
                    Err(format!("unknown name `{name}`"))
                }
            }
            Expr::Path(parts) => {
                // Namespace alias `h::name` -> spliced global `name`.
                if parts.len() >= 2
                    && self
                        .prog
                        .namespace_aliases
                        .iter()
                        .any(|(alias, _)| alias == &parts[0])
                {
                    if parts.len() == 2 {
                        return self.eval(&Expr::Name(parts[1].clone()));
                    }
                    return self.eval(&Expr::Path(parts[1..].to_vec()));
                }
                if parts.len() == 2 {
                    // Enum::Variant without payload
                    return Ok(Value::Enum(parts[0].clone(), parts[1].clone(), None));
                }
                Err(format!("unknown path {}", parts.join("::")))
            }
            Expr::Ref(target, _) => {
                let cell = self.place_cell(target)?;
                Ok(Value::Ref(cell))
            }
            Expr::Unary(op, x) => {
                if op == "await" {
                    let v = self.eval(x)?;
                    let result = self.drive_value(v)?;
                    self.check_cancelled()?;
                    return Ok(result);
                }
                let v = self.eval(x)?;
                match op.as_str() {
                    "-" => {
                        let v = deref(&v);
                        match v {
                            Value::Float(f) => Ok(Value::Float(-f)),
                            _ => Ok(Value::Int(
                                v.as_int()
                                    .checked_neg()
                                    .ok_or_else(|| "arithmetic overflow trap".to_string())?,
                            )),
                        }
                    }
                    "!" => Ok(Value::Bool(!v.truthy())),
                    "*" => match v {
                        Value::Ref(cell) => Ok(cell.borrow().clone()),
                        Value::Dyn { cell, .. } => Ok(cell.borrow().clone()),
                        other => Ok(other),
                    },
                    _ => Err(format!("unknown unary operator {op}")),
                }
            }
            Expr::Binary(op, l, r) => {
                match op.as_str() {
                    "&&" => {
                        let lv = self.eval(l)?;
                        if !lv.truthy() {
                            return Ok(Value::Bool(false));
                        }
                        return Ok(Value::Bool(self.eval(r)?.truthy()));
                    }
                    "||" => {
                        let lv = self.eval(l)?;
                        if lv.truthy() {
                            return Ok(Value::Bool(true));
                        }
                        return Ok(Value::Bool(self.eval(r)?.truthy()));
                    }
                    _ => {}
                }
                let lv = self.eval(l)?;
                let rv = self.eval(r)?;
                match op.as_str() {
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        let ord = compare(&lv, &rv);
                        Ok(Value::Bool(match op.as_str() {
                            "==" => ord == 0,
                            "!=" => ord != 0,
                            "<" => ord < 0,
                            "<=" => ord <= 0,
                            ">" => ord > 0,
                            _ => ord >= 0,
                        }))
                    }
                    _ => self.arith(op, &lv, &rv),
                }
            }
            Expr::Call(callee, args) => self.eval_call(callee, args),
            Expr::Method(recv, name, args) => self.eval_method(recv, name, args),
            Expr::Field(base, field) => {
                let cell = self.place_cell(&Expr::Field(base.clone(), field.clone()))?;
                let value = cell.borrow().clone();
                Ok(value)
            }
            Expr::Index(base, idx) => {
                let base_v = self.eval(base)?;
                let i = self.eval(idx)?.as_int();
                match deref(&base_v) {
                    Value::Array(elems) => {
                        if i < 0 || i as usize >= elems.len() {
                            Err(format!("index {i} out of bounds trap"))
                        } else {
                            Ok(elems[i as usize].borrow().clone())
                        }
                    }
                    Value::Str(bytes) => {
                        if i < 0 || i as usize >= bytes.len() {
                            Err(format!("index {i} out of bounds trap"))
                        } else {
                            Ok(Value::Int(bytes[i as usize] as i64))
                        }
                    }
                    _ => Err("index on non-array".to_string()),
                }
            }
            Expr::StructLit(name, fields) => {
                let mut cells = Vec::new();
                for (fname, value) in fields {
                    let v = self.eval(value)?;
                    cells.push((fname.clone(), Rc::new(RefCell::new(v))));
                }
                Ok(Value::Struct(name.clone(), cells))
            }
            Expr::ArrayLit(elems) => {
                let mut cells = Vec::new();
                for e in elems {
                    cells.push(Rc::new(RefCell::new(self.eval(e)?)));
                }
                Ok(Value::Array(cells))
            }
            Expr::ArrayRepeat(v, n) => {
                let value = self.eval(v)?;
                let mut cells = Vec::new();
                for _ in 0..*n {
                    cells.push(Rc::new(RefCell::new(value.clone())));
                }
                Ok(Value::Array(cells))
            }
            Expr::TupleLit(elems) => {
                let mut vs = Vec::new();
                for e in elems {
                    vs.push(self.eval(e)?);
                }
                Ok(Value::Tuple(vs))
            }
            Expr::If { cond, then, els } => {
                if self.eval(cond)?.truthy() {
                    match self.exec_block(then) {
                        Flow::Normal => Ok(Value::Unit),
                        Flow::Return(v) => {
                            self.pending = Some(Flow::Return(v));
                            Ok(Value::Unit)
                        }
                        Flow::Trap(msg) => Err(msg),
                        Flow::Break => {
                            self.pending = Some(Flow::Break);
                            Ok(Value::Unit)
                        }
                        Flow::Continue => {
                            self.pending = Some(Flow::Continue);
                            Ok(Value::Unit)
                        }
                    }
                } else if let Some(els) = els {
                    match self.exec_block(els) {
                        Flow::Normal => Ok(Value::Unit),
                        Flow::Return(v) => {
                            self.pending = Some(Flow::Return(v));
                            Ok(Value::Unit)
                        }
                        Flow::Trap(msg) => Err(msg),
                        Flow::Break => {
                            self.pending = Some(Flow::Break);
                            Ok(Value::Unit)
                        }
                        Flow::Continue => {
                            self.pending = Some(Flow::Continue);
                            Ok(Value::Unit)
                        }
                    }
                } else {
                    Ok(Value::Unit)
                }
            }
            Expr::While { cond, body } => {
                loop {
                    self.step()?;
                    if !self.eval(cond)?.truthy() {
                        break;
                    }
                    match self.exec_block(body) {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        Flow::Return(v) => {
                            self.pending = Some(Flow::Return(v));
                            return Ok(Value::Unit);
                        }
                        Flow::Trap(msg) => return Err(msg),
                    }
                }
                Ok(Value::Unit)
            }
            Expr::For { var, iter, body } => {
                let iter_v = self.eval(iter)?;
                let items: Vec<Value> = match &iter_v {
                    Value::Array(elems) => elems.iter().map(|c| c.borrow().clone()).collect(),
                    _ => return Err("for loop over non-iterable (Phase 1: range/array)".into()),
                };
                for item in items {
                    self.step()?;
                    self.scopes.push(HashMap::new());
                    self.declare(var, item);
                    let flow = self.exec_block(body);
                    self.scopes.pop();
                    match flow {
                        Flow::Normal | Flow::Continue => {}
                        Flow::Break => break,
                        Flow::Return(v) => {
                            self.pending = Some(Flow::Return(v));
                            return Ok(Value::Unit);
                        }
                        Flow::Trap(msg) => return Err(msg),
                    }
                }
                Ok(Value::Unit)
            }
            Expr::Range(a, b, incl) => {
                let start = self.eval(a)?.as_int();
                let end = self.eval(b)?.as_int();
                let mut cells = Vec::new();
                let mut i = start;
                while i < end || (*incl && i == end) {
                    cells.push(Rc::new(RefCell::new(Value::Int(i))));
                    i += 1;
                    if cells.len() > 1_000_000 {
                        return Err("range too large".to_string());
                    }
                }
                Ok(Value::Array(cells))
            }
            Expr::Match { scrut, arms } => {
                let scrut_v = self.eval(scrut)?;
                for (pat, guard, body) in arms {
                    if pattern_matches(pat, &scrut_v) {
                        self.scopes.push(HashMap::new());
                        self.bind_pattern(pat, scrut_v.clone());
                        let guard_ok = match guard {
                            Some(g) => self.eval(g).map(|v| v.truthy()),
                            None => Ok(true),
                        };
                        match guard_ok {
                            Ok(true) => {
                                let mut result = Ok(Value::Unit);
                                for (idx, stmt) in body.iter().enumerate() {
                                    if idx + 1 == body.len() {
                                        if let Stmt::Expr(e) = stmt {
                                            result = self.eval(e);
                                            break;
                                        }
                                    }
                                    match self.exec_stmt(stmt) {
                                        Flow::Normal => {}
                                        Flow::Return(v) => {
                                            self.pending = Some(Flow::Return(v));
                                            result = Ok(Value::Unit);
                                            break;
                                        }
                                        Flow::Trap(msg) => {
                                            result = Err(msg);
                                            break;
                                        }
                                        Flow::Break => {
                                            self.pending = Some(Flow::Break);
                                            result = Ok(Value::Unit);
                                            break;
                                        }
                                        Flow::Continue => {
                                            self.pending = Some(Flow::Continue);
                                            result = Ok(Value::Unit);
                                            break;
                                        }
                                    }
                                }
                                let protected: Vec<Value> = match &result {
                                    Ok(v) => vec![v.clone()],
                                    Err(_) => Vec::new(),
                                };
                                self.drop_cancel_scope(&protected);
                                self.scopes.pop();
                                return result;
                            }
                            Ok(false) => {
                                self.drop_cancel_scope(std::slice::from_ref(&scrut_v));
                                self.scopes.pop();
                                continue;
                            }
                            Err(msg) => {
                                self.scopes.pop();
                                return Err(msg);
                            }
                        }
                    }
                }
                Err("non-exhaustive match at runtime".to_string())
            }
            Expr::Block(stmts) => match self.exec_block(stmts) {
                Flow::Normal => Ok(Value::Unit),
                Flow::Return(v) => {
                    self.pending = Some(Flow::Return(v));
                    Ok(Value::Unit)
                }
                Flow::Trap(msg) => Err(msg),
                Flow::Break => {
                    self.pending = Some(Flow::Break);
                    Ok(Value::Unit)
                }
                Flow::Continue => {
                    self.pending = Some(Flow::Continue);
                    Ok(Value::Unit)
                }
            },
            Expr::Closure { params, body, .. } => Ok(Value::Closure {
                params: params.clone(),
                body: body.clone(),
                env: self.scopes.clone(),
            }),
            Expr::Cast(ty, x) => {
                let v = deref(&self.eval(x)?);
                Ok(match ty {
                    Type::Named(n, _) if n == "f64" || n == "f32" => Value::Float(v.as_float()),
                    Type::Named(n, _) if n == "bool" => {
                        Value::Bool(v.as_int() != 0 || v.as_float() != 0.0)
                    }
                    Type::Named(n, _) if n == "char" => {
                        let c = char::from_u32(v.as_int() as u32)
                            .ok_or_else(|| "invalid char cast trap".to_string())?;
                        Value::Char(c)
                    }
                    _ => Value::Int(match v {
                        Value::Float(f) => {
                            if f.is_nan() {
                                0
                            } else if f >= i64::MAX as f64 {
                                i64::MAX
                            } else if f <= i64::MIN as f64 {
                                i64::MIN
                            } else {
                                f as i64
                            }
                        }
                        _ => v.as_int(),
                    }),
                })
            }
            Expr::Try(x) => {
                let v = self.eval(x)?;
                match v {
                    Value::Enum(_, variant, payload) => {
                        if variant == "Some" || variant == "Ok" {
                            Ok(payload.map(|p| *p).unwrap_or(Value::Unit))
                        } else {
                            // early return: encode as trap with marker handled
                            // by callers via Flow; Phase 1 uses a sentinel error
                            // string that call_fn converts. Simpler: return the
                            // enum itself and let `?` sites in corpus use it as
                            // value only on the success path; failure path is a
                            // trap in the reference (documented limit).
                            self.pending = Some(Flow::Return(Value::Enum(
                                if variant == "None" {
                                    "Option".to_string()
                                } else {
                                    "Result".to_string()
                                },
                                variant,
                                payload,
                            )));
                            Ok(Value::Unit)
                        }
                    }
                    other => Ok(other),
                }
            }
            Expr::Unsafe(stmts) => match self.exec_block(stmts) {
                Flow::Normal => Ok(Value::Unit),
                Flow::Return(v) => {
                    self.pending = Some(Flow::Return(v));
                    Ok(Value::Unit)
                }
                Flow::Trap(msg) => Err(msg),
                Flow::Break => {
                    self.pending = Some(Flow::Break);
                    Ok(Value::Unit)
                }
                Flow::Continue => {
                    self.pending = Some(Flow::Continue);
                    Ok(Value::Unit)
                }
            },
            Expr::MacroCall(name, _) => match crate::parser::expand_macro(name) {
                Some(stmts) => match self.exec_block(&stmts) {
                    Flow::Normal => Ok(Value::Unit),
                    Flow::Return(v) => {
                        self.pending = Some(Flow::Return(v));
                        Ok(Value::Unit)
                    }
                    Flow::Trap(msg) => Err(msg),
                    Flow::Break => {
                        self.pending = Some(Flow::Break);
                        Ok(Value::Unit)
                    }
                    Flow::Continue => {
                        self.pending = Some(Flow::Continue);
                        Ok(Value::Unit)
                    }
                },
                None => Err(format!(
                    "macro `{name}`: reference supports only the simple () => {{ ... }} rule shape"
                )),
            },
        }
    }

    // ----- async executor -----

    fn scalar_kind_of_value(&self, value: &Value) -> ScalarKind {
        match value {
            Value::Bool(_) => ScalarKind::Bool,
            Value::Float(_) => ScalarKind::Float,
            Value::Char(_) => ScalarKind::Char,
            Value::Unit => ScalarKind::Unit,
            Value::Future(kind) => match &**kind {
                FutureKind::AsyncCall { name, .. } => match self.fns.get(name) {
                    Some(f) => scalar_kind_of_type(&f.ret),
                    None => ScalarKind::Int,
                },
                FutureKind::Ready(v) => self.scalar_kind_of_value(v),
                FutureKind::Yield | FutureKind::Sleep(_) => ScalarKind::Int,
                FutureKind::Select(_, arms) => arms
                    .first()
                    .map(|a| self.scalar_kind_of_value(a))
                    .unwrap_or(ScalarKind::Int),
            },
            Value::Task(id) => self
                .tasks
                .get(*id)
                .map(|t| t.borrow().kind)
                .unwrap_or(ScalarKind::Int),
            _ => ScalarKind::Int,
        }
    }

    fn check_cancelled(&self) -> Result<(), String> {
        if let Some(id) = self.current_tasks.last() {
            if let Some(task) = self.tasks.get(*id) {
                if task.borrow().cancel_requested {
                    return Err(CANCELLED_MARKER.to_string());
                }
            }
        }
        Ok(())
    }

    fn spawn_task_value(&mut self, future: Value) -> Value {
        let kind = self.scalar_kind_of_value(&future);
        let id = self.tasks.len();
        self.tasks.push(Rc::new(RefCell::new(TaskState {
            future: Some(future),
            status: TaskStatus::Pending,
            kind,
            cancel_requested: false,
        })));
        self.ready_queue.push_back(id);
        Value::Task(id)
    }

    /// Cancel a task; returns 1 if newly cancelled, 0 if already
    /// completed/cancelled. Deep: propagates to the spawned child
    /// the task is currently awaiting and to select arms of a
    /// not-yet-started task future.
    fn cancel_task_id(&mut self, id: usize) -> i64 {
        let task = match self.tasks.get(id) {
            Some(t) => t.clone(),
            None => return 0,
        };
        let (newly, dropped_future) = {
            let mut state = task.borrow_mut();
            if matches!(state.status, TaskStatus::Ready(_) | TaskStatus::Cancelled) {
                (0, None)
            } else if matches!(state.status, TaskStatus::Pending) {
                state.status = TaskStatus::Cancelled;
                (1, state.future.take())
            } else if state.cancel_requested {
                (0, None)
            } else {
                state.cancel_requested = true;
                (1, None)
            }
        };
        if let Some(future) = dropped_future {
            self.cancel_future_value(future);
        }
        if newly == 1 {
            if let Some(child) = self.awaiting.get(&id).copied() {
                self.cancel_task_id(child);
            }
        }
        newly
    }

    fn cancel_future_value(&mut self, value: Value) {
        match value {
            Value::Task(id) => {
                self.cancel_task_id(id);
            }
            Value::Future(kind) => {
                if let FutureKind::Select(_, arms) = *kind {
                    for arm in arms {
                        self.cancel_future_value(arm);
                    }
                }
            }
            _ => {}
        }
    }

    fn run_one_ready_task(&mut self) -> Result<bool, String> {
        while let Some(id) = self.ready_queue.pop_front() {
            let task = match self.tasks.get(id) {
                Some(t) => t.clone(),
                None => continue,
            };
            let future = {
                let mut state = task.borrow_mut();
                if matches!(state.status, TaskStatus::Pending) {
                    state.status = TaskStatus::Running;
                    state.future.take()
                } else {
                    None
                }
            };
            let future = match future {
                Some(f) => f,
                None => continue,
            };
            self.current_tasks.push(id);
            let result = self.drive_value(future);
            self.current_tasks.pop();
            match result {
                Ok(v) => {
                    let mut state = task.borrow_mut();
                    if state.cancel_requested {
                        state.status = TaskStatus::Cancelled;
                    } else {
                        state.status = TaskStatus::Ready(v);
                    }
                }
                Err(msg) if msg == CANCELLED_MARKER => {
                    task.borrow_mut().status = TaskStatus::Cancelled;
                }
                Err(msg) => {
                    task.borrow_mut().status = TaskStatus::Cancelled;
                    return Err(msg);
                }
            }
            return Ok(true);
        }
        Ok(false)
    }

    fn run_ready_tasks(&mut self) -> Result<(), String> {
        while self.run_one_ready_task()? {}
        Ok(())
    }

    fn drive_task(&mut self, id: usize) -> Result<Value, String> {
        if let Some(&current) = self.current_tasks.last() {
            if current != id {
                self.awaiting.insert(current, id);
            }
        }
        let result = self.drive_task_inner(id);
        if let Some(&current) = self.current_tasks.last() {
            self.awaiting.remove(&current);
        }
        result
    }

    fn drive_task_inner(&mut self, id: usize) -> Result<Value, String> {
        loop {
            self.step()?;
            let task = self
                .tasks
                .get(id)
                .cloned()
                .ok_or_else(|| "await/block_on of unknown task".to_string())?;
            {
                let state = task.borrow();
                match &state.status {
                    TaskStatus::Ready(v) => return Ok(v.clone()),
                    TaskStatus::Cancelled => {
                        return Ok(cancelled_sentinel(state.kind));
                    }
                    TaskStatus::Running => {
                        return Err(
                            "deadlocked await/block_on: task is already running (trap)".to_string()
                        );
                    }
                    TaskStatus::Pending => {}
                }
            }
            if !self.run_one_ready_task()? {
                return Err("deadlocked block_on: task can never be woken (trap)".to_string());
            }
        }
    }

    fn drive_value(&mut self, value: Value) -> Result<Value, String> {
        match value {
            Value::Future(kind) => self.drive_future(*kind),
            Value::Task(id) => self.drive_task(id),
            _ => Err("await/block_on of a non-Future/Task value".to_string()),
        }
    }

    fn drive_future(&mut self, kind: FutureKind) -> Result<Value, String> {
        self.step()?;
        match kind {
            FutureKind::Ready(v) => Ok(v),
            FutureKind::Yield => {
                // Suspension point: ready spawned tasks run first.
                self.run_ready_tasks()?;
                self.check_cancelled()?;
                Ok(Value::Int(0))
            }
            FutureKind::Sleep(ms) => {
                // Virtual time: never blocks other tasks, returns ms.
                self.run_ready_tasks()?;
                self.check_cancelled()?;
                Ok(Value::Int(ms))
            }
            FutureKind::AsyncCall { name, args } => {
                let f = self
                    .fns
                    .get(&name)
                    .copied()
                    .ok_or_else(|| format!("unknown async fn `{name}`"))?;
                if !f.is_async {
                    return Err(format!("`{name}` is not an async fn"));
                }
                self.call_fn(f, args, None)
            }
            FutureKind::Select(_, arms) => self.drive_select(arms),
        }
    }

    fn select_arm_ready(&self, arm: &Value, polled: bool) -> Option<Value> {
        match arm {
            Value::Future(kind) => match &**kind {
                FutureKind::Ready(v) => Some(v.clone()),
                FutureKind::Yield if polled => Some(Value::Int(0)),
                FutureKind::Sleep(ms) if polled => Some(Value::Int(*ms)),
                _ => None,
            },
            Value::Task(id) => {
                let task = self.tasks.get(*id)?;
                let state = task.borrow();
                match &state.status {
                    TaskStatus::Ready(v) => Some(v.clone()),
                    TaskStatus::Cancelled => Some(cancelled_sentinel(state.kind)),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Select rounds: poll arms in order, earliest Ready wins, every
    /// loser is deep-cancelled before the winner returns. Advance
    /// order when no arm is ready: yield arms wake, then one ready
    /// spawned task runs, then an async-call/nested-select arm is
    /// driven (eager poll — a documented limit: an arm that would
    /// suspend in the product runs to completion here, so it can win
    /// over a later arm that the product would wake first), then the
    /// shortest sleep expires.
    fn drive_select(&mut self, arms: Vec<Value>) -> Result<Value, String> {
        let mut arms: Vec<(Value, bool)> = arms.into_iter().map(|a| (a, false)).collect();
        loop {
            self.step()?;
            for i in 0..arms.len() {
                if let Some(winner) = self.select_arm_ready(&arms[i].0, arms[i].1) {
                    for (j, (arm, _)) in arms.into_iter().enumerate() {
                        if j != i {
                            self.cancel_future_value(arm);
                        }
                    }
                    self.check_cancelled()?;
                    return Ok(winner);
                }
            }
            let mut advanced = false;
            for (arm, polled) in arms.iter_mut() {
                if !*polled && matches!(arm, Value::Future(k) if matches!(**k, FutureKind::Yield)) {
                    *polled = true;
                    advanced = true;
                }
            }
            if advanced {
                continue;
            }
            if self.run_one_ready_task()? {
                continue;
            }
            let eager = arms.iter().position(|(arm, _)| {
                matches!(
                    arm,
                    Value::Future(k)
                        if matches!(
                            **k,
                            FutureKind::AsyncCall { .. } | FutureKind::Select(_, _)
                        )
                )
            });
            if let Some(pos) = eager {
                let (winner_arm, _) = arms.remove(pos);
                let winner = self.drive_value(winner_arm)?;
                for (arm, _) in arms {
                    self.cancel_future_value(arm);
                }
                self.check_cancelled()?;
                return Ok(winner);
            }
            let min_sleep = arms
                .iter()
                .filter(|(_, polled)| !polled)
                .filter_map(|(arm, _)| match arm {
                    Value::Future(k) => match &**k {
                        FutureKind::Sleep(ms) => Some(*ms),
                        _ => None,
                    },
                    _ => None,
                })
                .min();
            if let Some(min_ms) = min_sleep {
                for (arm, polled) in arms.iter_mut() {
                    if let Value::Future(k) = arm {
                        if let FutureKind::Sleep(ms) = &**k {
                            if *ms == min_ms {
                                *polled = true;
                            }
                        }
                    }
                }
                continue;
            }
            return Err("select with no runnable arm (deadlock trap)".to_string());
        }
    }

    fn eval_async_builtin(&mut self, name: &str, args: &[Expr]) -> Result<Value, String> {
        let arg = |ck: &mut Self, i: usize| -> Result<Value, String> {
            match args.get(i) {
                Some(e) => ck.eval(e),
                None => Err(format!("`{name}` missing argument {}", i + 1)),
            }
        };
        match name {
            "block_on" => {
                let v = arg(self, 0)?;
                let result = self.drive_value(v)?;
                self.check_cancelled()?;
                Ok(result)
            }
            "spawn_task" => {
                let v = arg(self, 0)?;
                match v {
                    Value::Future(_) => Ok(self.spawn_task_value(v)),
                    _ => Err("spawn_task of a non-Future value".to_string()),
                }
            }
            "ready_task" => Ok(Value::Future(Box::new(FutureKind::Ready(arg(self, 0)?)))),
            "sleep_task" => {
                let ms = arg(self, 0)?.as_int();
                Ok(Value::Future(Box::new(FutureKind::Sleep(ms))))
            }
            "yield_task" => Ok(Value::Future(Box::new(FutureKind::Yield))),
            "cancel_task" => {
                let v = arg(self, 0)?;
                match v {
                    Value::Task(id) => Ok(Value::Int(self.cancel_task_id(id))),
                    _ => Err("cancel_task of a non-Task value".to_string()),
                }
            }
            "select2" | "select3" | "select4" => {
                let want = match name {
                    "select2" => 2,
                    "select3" => 3,
                    _ => 4,
                };
                let mut arms = Vec::new();
                for i in 0..want {
                    arms.push(arg(self, i)?);
                }
                let id = self.next_select_id;
                self.next_select_id += 1;
                Ok(Value::Future(Box::new(FutureKind::Select(id, arms))))
            }
            "forget" => {
                let v = arg(self, 0)?;
                match v {
                    Value::Task(id) => self.detached_tasks.push(id),
                    Value::Future(kind) => {
                        if let FutureKind::Select(id, _) = *kind {
                            self.detached_selects.push(id);
                        }
                    }
                    _ => {}
                }
                Ok(Value::Unit)
            }
            _ => Err(format!("builtin `{name}` is not an async builtin")),
        }
    }

    fn eval_args(&mut self, args: &[Expr]) -> Result<Vec<Value>, String> {
        let mut vs = Vec::new();
        for a in args {
            vs.push(self.eval(a)?);
        }
        Ok(vs)
    }

    fn eval_call(&mut self, callee: &Expr, args: &[Expr]) -> Result<Value, String> {
        match callee {
            Expr::Name(name) => {
                match name.as_str() {
                    "Some" | "Ok" | "Err" => {
                        let payload = match args.first() {
                            Some(a) => Some(Box::new(self.eval(a)?)),
                            None => None,
                        };
                        let enum_name = if name == "Some" { "Option" } else { "Result" };
                        return Ok(Value::Enum(enum_name.to_string(), name.clone(), payload));
                    }
                    _ => {}
                }
                if let Some(f) = self.fns.get(name).copied() {
                    let vs = self.eval_args(args)?;
                    if f.is_async {
                        // Lazy: arguments are copied into the future
                        // env; the body runs only when driven.
                        return Ok(Value::Future(Box::new(FutureKind::AsyncCall {
                            name: name.clone(),
                            args: vs,
                        })));
                    }
                    let vs = self.coerce_args(&f.params, vs);
                    return self.call_fn(f, vs, None);
                }
                if matches!(
                    name.as_str(),
                    "block_on"
                        | "spawn_task"
                        | "ready_task"
                        | "sleep_task"
                        | "yield_task"
                        | "cancel_task"
                        | "select2"
                        | "select3"
                        | "select4"
                        | "forget"
                ) {
                    return self.eval_async_builtin(name, args);
                }
                if crate::stdmodel::lookup_std(name).is_some()
                    || crate::stdmodel::is_diagnostic_std(name)
                {
                    return self.call_builtin(name, args);
                }
                // enum variant constructor
                for ed in &self.prog.enums {
                    if ed.variants.iter().any(|(v, _)| v == name) {
                        let payload = match args.first() {
                            Some(a) => Some(Box::new(self.eval(a)?)),
                            None => None,
                        };
                        return Ok(Value::Enum(ed.name.clone(), name.clone(), payload));
                    }
                }
                // closure / fn value variable
                if let Some(cell) = self.lookup_cell(name) {
                    let v = cell.borrow().clone();
                    return self.call_value(v, args);
                }
                Err(format!("unknown function `{name}`"))
            }
            Expr::Path(parts) => {
                // Namespace alias `h::name(...)` / `h::Type::assoc(...)`.
                if parts.len() >= 2
                    && self
                        .prog
                        .namespace_aliases
                        .iter()
                        .any(|(alias, _)| alias == &parts[0])
                {
                    if parts.len() == 2 {
                        return self.eval_call(&Expr::Name(parts[1].clone()), args);
                    }
                    return self.eval_call(&Expr::Path(parts[1..].to_vec()), args);
                }
                if parts.len() == 2 {
                    if self.prog.enums.iter().any(|e| e.name == parts[0]) {
                        let payload = match args.first() {
                            Some(a) => Some(Box::new(self.eval(a)?)),
                            None => None,
                        };
                        return Ok(Value::Enum(parts[0].clone(), parts[1].clone(), payload));
                    }
                    if let Some(m) = self
                        .methods
                        .get(&(parts[0].clone(), parts[1].clone()))
                        .copied()
                    {
                        if m.is_async {
                            return Err(format!("async method `{}` is not supported", parts[1]));
                        }
                        let vs = self.eval_args(args)?;
                        let vs = self.coerce_args(&m.params, vs);
                        return self.call_fn(m, vs, None);
                    }
                }
                Err(format!("unknown path {}", parts.join("::")))
            }
            _ => {
                let v = self.eval(callee)?;
                self.call_value(v, args)
            }
        }
    }

    fn call_value(&mut self, v: Value, args: &[Expr]) -> Result<Value, String> {
        match v {
            Value::FnRef(name) => {
                let f = self
                    .fns
                    .get(&name)
                    .copied()
                    .ok_or_else(|| format!("unknown function `{name}`"))?;
                if f.is_async {
                    return Err(format!(
                        "async fn `{name}` cannot be used as a value; call it to get a Future"
                    ));
                }
                let vs = self.eval_args(args)?;
                let vs = self.coerce_args(&f.params, vs);
                self.call_fn(f, vs, None)
            }
            Value::Closure { params, body, env } => {
                let vs = self.eval_args(args)?;
                let vs = self.coerce_args(&params, vs);
                let saved = std::mem::replace(&mut self.scopes, env);
                self.scopes.push(HashMap::new());
                for (p, v) in params.iter().zip(vs) {
                    self.declare(&p.name, v);
                }
                let flow = self.exec_block(&body);
                self.pending = None;
                self.scopes = saved;
                match flow {
                    Flow::Normal => Ok(Value::Unit),
                    Flow::Return(v) => Ok(v),
                    Flow::Trap(msg) => Err(msg),
                    Flow::Break => Err("break in closure".into()),
                    Flow::Continue => Err("continue in closure".into()),
                }
            }
            _ => Err("call of non-function value".to_string()),
        }
    }

    /// Dyn vtable lookup: trait impl for the concrete type, walking
    /// supertraits; falls back to a trait default method body.
    fn find_dyn_method(&self, trait_name: &str, concrete: &str, name: &str) -> Option<&'a FnDecl> {
        let mut stack = vec![trait_name.to_string()];
        let mut visited: Vec<String> = Vec::new();
        let mut default_method: Option<&'a FnDecl> = None;
        while let Some(t) = stack.pop() {
            if visited.contains(&t) {
                continue;
            }
            visited.push(t.clone());
            if let Some(m) =
                self.trait_methods
                    .get(&(t.clone(), concrete.to_string(), name.to_string()))
            {
                return Some(*m);
            }
            if let Some(td) = self.prog.traits.iter().find(|tr| tr.name == t) {
                if default_method.is_none() {
                    if let Some(m) = td
                        .methods
                        .iter()
                        .find(|m| m.name == name && m.body.is_some())
                    {
                        default_method = Some(m);
                    }
                }
                for s in &td.supertraits {
                    stack.push(s.clone());
                }
            }
        }
        default_method
    }

    fn eval_method(&mut self, recv: &Expr, name: &str, args: &[Expr]) -> Result<Value, String> {
        if name == "len" {
            let v = deref(&self.eval(recv)?);
            return Ok(Value::Int(match v {
                Value::Str(bytes) => bytes.len() as i64,
                Value::Array(elems) => elems.len() as i64,
                Value::Map(entries) => entries.len() as i64,
                _ => 0,
            }));
        }
        let recv_cell = self.place_cell(recv).ok();
        let recv_v = self.eval(recv)?;
        // dyn dispatch through the trait vtable: the impl is chosen
        // by (trait, concrete type), so an inherent method with the
        // same name does not shadow the trait method here.
        if let Some((trait_name, cell)) = extract_dyn(&recv_v) {
            let concrete = match &*cell.borrow() {
                Value::Struct(n, _) => n.clone(),
                Value::Enum(n, _, _) => n.clone(),
                _ => String::new(),
            };
            let method = self.find_dyn_method(&trait_name, &concrete, name);
            return match method {
                Some(m) => {
                    let vs = self.eval_args(args)?;
                    let vs = self.coerce_args(&m.params, vs);
                    self.call_fn(m, vs, Some(cell))
                }
                None => Err(format!(
                    "no method `{name}` on `&dyn {trait_name}` for `{concrete}`"
                )),
            };
        }
        let type_name = match deref(&recv_v) {
            Value::Struct(n, _) => n,
            Value::Enum(n, _, _) => n,
            Value::Str(_) => "String".to_string(),
            Value::Array(_) => "Vec".to_string(),
            Value::Map(_) => "Map".to_string(),
            Value::Boxed(_) => "Box".to_string(),
            _ => String::new(),
        };
        let method = self
            .methods
            .get(&(type_name.clone(), name.to_string()))
            .copied()
            .or_else(|| {
                self.methods
                    .get(&("*".to_string(), name.to_string()))
                    .copied()
            });
        if let Some(m) = method {
            if m.is_async {
                return Err(format!("async method `{name}` is not supported"));
            }
            let vs = self.eval_args(args)?;
            let vs = self.coerce_args(&m.params, vs);
            return self.call_fn(m, vs, recv_cell);
        }
        // Documented std is free functions, not methods; these few
        // method spellings are kept from Phase 1 with corrected
        // return shapes (bool / Option, matching the free functions).
        match (type_name.as_str(), name) {
            ("String", "push_str") | ("String", "push") => {
                if let (Some(cell), Some(arg)) = (recv_cell, args.first()) {
                    let bytes = bytes_of(&self.eval(arg)?);
                    if let Value::Str(cur) = &mut *cell.borrow_mut() {
                        cur.extend_from_slice(&bytes);
                    }
                }
                Ok(Value::Bool(true))
            }
            ("Vec", "push") => {
                if let (Some(cell), Some(arg)) = (recv_cell, args.first()) {
                    let v = self.eval(arg)?;
                    if let Value::Array(elems) = &mut *cell.borrow_mut() {
                        elems.push(Rc::new(RefCell::new(v)));
                    }
                }
                Ok(Value::Int(0))
            }
            ("Vec", "pop") => {
                if let Some(cell) = recv_cell {
                    if let Value::Array(elems) = &mut *cell.borrow_mut() {
                        if let Some(c) = elems.pop() {
                            return Ok(option_value(Some(c.borrow().clone())));
                        }
                    }
                }
                Ok(option_value(None))
            }
            _ => Err(format!(
                "no method `{name}` on `{type_name}` (std is free functions; \
                 see docs/STD_FIDELITY.md)"
            )),
        }
    }

    /// Cell behind a `&T` / `&mut T` argument (or a fresh cell for a
    /// by-value argument, whose mutations are then unobservable).
    fn arg_cell(&mut self, e: &Expr) -> Result<Cell, String> {
        match self.eval(e)? {
            Value::Ref(cell) => Ok(cell),
            v => Ok(Rc::new(RefCell::new(v))),
        }
    }

    fn env_lookup(&self, name: &str) -> Option<Vec<u8>> {
        self.env_overlay
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| v.clone())
    }

    fn call_builtin(&mut self, name: &str, args: &[Expr]) -> Result<Value, String> {
        let canon = crate::stdmodel::canonical_std(name).unwrap_or(name);
        let Some(std_fn) = crate::stdmodel::std_fn(canon) else {
            return Err(format!(
                "std function `{name}` is not modelled in pirbaba-ref \
                 Phase 2 (diagnostic stub, see docs/STD_FIDELITY.md)"
            ));
        };
        if std_fn.fidelity == crate::stdmodel::Fidelity::Diagnostic {
            return Err(format!(
                "std function `{name}` is not modelled in pirbaba-ref \
                 Phase 2 (diagnostic stub, see docs/STD_FIDELITY.md)"
            ));
        }
        if args.len() < std_fn.min_args || args.len() > std_fn.max_args {
            return Err(format!(
                "wrong number of arguments to `{name}`: expected {}..={}, got {}",
                std_fn.min_args,
                std_fn.max_args,
                args.len()
            ));
        }
        match canon {
            "print" | "eprint" | "println" | "eprintln" => {
                let mut n = 0i64;
                if let Some(a) = args.first() {
                    let bytes = bytes_of(&self.eval(a)?);
                    n = bytes.len() as i64;
                    self.stdout.push_str(&String::from_utf8_lossy(&bytes));
                }
                if canon == "println" || canon == "eprintln" {
                    self.stdout.push('\n');
                    n += 1;
                }
                Ok(Value::Int(n))
            }
            "print_i64" | "eprint_i64" | "println_i64" | "eprintln_i64" | "print_f64"
            | "println_f64" | "print_bool" | "println_bool" => {
                let v = self.eval(&args[0])?;
                let s = v.display();
                let mut n = s.len() as i64;
                self.stdout.push_str(&s);
                if canon.starts_with("println") || canon.starts_with("eprintln") {
                    self.stdout.push('\n');
                    n += 1;
                }
                Ok(Value::Int(n))
            }
            "print_string" | "println_string" => {
                let bytes = bytes_of(&self.eval(&args[0])?);
                let mut n = bytes.len() as i64;
                self.stdout.push_str(&String::from_utf8_lossy(&bytes));
                if canon == "println_string" {
                    self.stdout.push('\n');
                    n += 1;
                }
                Ok(Value::Int(n))
            }
            "panic" => {
                let v = match args.first() {
                    Some(a) => self.eval(a)?.as_int(),
                    None => 0,
                };
                Err(format!("panic({v})"))
            }
            "wrapping_add" | "wrapping_sub" | "wrapping_mul" => {
                let a = self.eval(&args[0])?.as_int();
                let b = self.eval(&args[1])?.as_int();
                Ok(Value::Int(match canon {
                    "wrapping_add" => a.wrapping_add(b),
                    "wrapping_sub" => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                }))
            }
            "wrapping_neg" => Ok(Value::Int(self.eval(&args[0])?.as_int().wrapping_neg())),
            "wrapping_shl" | "wrapping_shr" => {
                let a = self.eval(&args[0])?.as_int();
                let b = (self.eval(&args[1])?.as_int() & 63) as u32;
                Ok(Value::Int(if canon == "wrapping_shl" {
                    a.wrapping_shl(b)
                } else {
                    a.wrapping_shr(b)
                }))
            }
            "checked_add" | "checked_sub" | "checked_mul" => {
                let a = self.eval(&args[0])?.as_int();
                let b = self.eval(&args[1])?.as_int();
                let r = match canon {
                    "checked_add" => a.checked_add(b),
                    "checked_sub" => a.checked_sub(b),
                    _ => a.checked_mul(b),
                };
                Ok(option_value(r.map(Value::Int)))
            }
            "tzcnt" => Ok(Value::Int(
                self.eval(&args[0])?.as_int().trailing_zeros() as i64
            )),
            "popcnt" => Ok(Value::Int(self.eval(&args[0])?.as_int().count_ones() as i64)),
            "char_code" => Ok(Value::Int(self.eval(&args[0])?.as_int())),
            "char_of" | "char_from_code" => {
                let code = self.eval(&args[0])?.as_int();
                let found = u32::try_from(code).ok().and_then(char::from_u32);
                match (canon, found) {
                    ("char_from_code", f) => Ok(option_value(f.map(Value::Char))),
                    (_, Some(c)) => Ok(Value::Char(c)),
                    _ => Err("char_of invalid codepoint trap".into()),
                }
            }
            "f64_bits" => Ok(Value::Int(self.eval(&args[0])?.as_float().to_bits() as i64)),
            "bits_f64" => Ok(Value::Float(f64::from_bits(
                self.eval(&args[0])?.as_int() as u64
            ))),
            "f32_bits" => Ok(Value::Int(
                (self.eval(&args[0])?.as_float() as f32).to_bits() as i64,
            )),
            "bits_f32" => Ok(Value::Float(
                f32::from_bits(self.eval(&args[0])?.as_int() as u32) as f64,
            )),
            "argc" => Ok(Value::Int(0)),
            "arg" => {
                let _ = self.eval(&args[0])?;
                Ok(Value::Str(Vec::new()))
            }
            "forget" => {
                let _ = self.eval(&args[0])?;
                Ok(Value::Unit)
            }
            "cast" => self.eval(&args[0]),
            "parse_i64" => {
                let s = self.eval(&args[0])?.display();
                Ok(option_value(s.trim().parse::<i64>().ok().map(Value::Int)))
            }
            "parse_f64" => {
                let s = self.eval(&args[0])?.display();
                let t = s.trim();
                // Documented naive decimal parse: reject inf/nan/hex
                // spellings Rust would otherwise accept.
                let ok = !t.is_empty()
                    && t.chars()
                        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'));
                let v = if ok { t.parse::<f64>().ok() } else { None };
                Ok(option_value(v.map(Value::Float)))
            }
            // ---- Vec ----
            "vec_new" => Ok(Value::Array(Vec::new())),
            "vec_init" | "vec_clear" | "vec_free" => {
                let cell = self.arg_cell(&args[0])?;
                *cell.borrow_mut() = Value::Array(Vec::new());
                Ok(Value::Int(0))
            }
            "vec_len" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(Value::Int(match v {
                    Value::Array(elems) => elems.len() as i64,
                    _ => 0,
                }))
            }
            "vec_push" => {
                let cell = self.arg_cell(&args[0])?;
                let v = self.eval(&args[1])?;
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    elems.push(Rc::new(RefCell::new(v)));
                }
                // i64 result undocumented; examples never assert it.
                Ok(Value::Int(0))
            }
            "vec_get" | "vec_at" => {
                let v = deref(&self.eval(&args[0])?);
                let i = self.eval(&args[1])?.as_int();
                match v {
                    Value::Array(elems) => {
                        let found = usize::try_from(i)
                            .ok()
                            .and_then(|idx| elems.get(idx))
                            .map(|c| c.borrow().clone());
                        match (canon, found) {
                            ("vec_get", f) => Ok(option_value(f)),
                            (_, Some(v)) => Ok(v),
                            _ => Err(format!("vec_at index {i} out of bounds trap")),
                        }
                    }
                    _ => Err(format!("{canon} on non-vec")),
                }
            }
            "vec_set" => {
                let cell = self.arg_cell(&args[0])?;
                let i = self.eval(&args[1])?.as_int();
                let v = self.eval(&args[2])?;
                let mut done = false;
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    if let Some(slot) = usize::try_from(i).ok().and_then(|idx| elems.get(idx)) {
                        *slot.borrow_mut() = v;
                        done = true;
                    }
                }
                Ok(Value::Bool(done))
            }
            "vec_pop" => {
                let cell = self.arg_cell(&args[0])?;
                let mut found = None;
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    found = elems.pop().map(|c| c.borrow().clone());
                }
                Ok(option_value(found))
            }
            "vec_slice" | "vec_slice_mut" => {
                // Snapshot of shared element cells: element writes are
                // visible both ways; later pushes are not (borrow rules
                // forbid spanning a reallocating mutation anyway).
                let v = deref(&self.eval(&args[0])?);
                match v {
                    Value::Array(elems) => Ok(Value::Array(elems)),
                    _ => Err(format!("{canon} on non-vec")),
                }
            }
            "vec_push_ref" => {
                let cell = self.arg_cell(&args[0])?;
                let src = self.arg_cell(&args[1])?;
                let v = src.borrow().clone();
                *src.borrow_mut() = Value::Int(0); // zero the source
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    elems.push(Rc::new(RefCell::new(v)));
                }
                Ok(Value::Int(0))
            }
            "vec_get_ref" | "vec_set_ref" => {
                let cell = self.arg_cell(&args[0])?;
                let i = self.eval(&args[1])?.as_int();
                let other = self.arg_cell(&args[2])?;
                let mut done = false;
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    if let Some(slot) = usize::try_from(i).ok().and_then(|idx| elems.get(idx)) {
                        if canon == "vec_get_ref" {
                            let v = slot.borrow().clone();
                            *slot.borrow_mut() = Value::Int(0);
                            *other.borrow_mut() = v;
                        } else {
                            let v = other.borrow().clone();
                            *other.borrow_mut() = Value::Int(0);
                            *slot.borrow_mut() = v;
                        }
                        done = true;
                    }
                }
                Ok(Value::Bool(done))
            }
            "vec_pop_ref" => {
                let cell = self.arg_cell(&args[0])?;
                let dst = self.arg_cell(&args[1])?;
                let mut done = false;
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    if let Some(c) = elems.pop() {
                        *dst.borrow_mut() = c.borrow().clone();
                        done = true;
                    }
                }
                Ok(Value::Bool(done))
            }
            // ---- String ----
            "string_new" => Ok(Value::Str(Vec::new())),
            "string_init" | "string_clear" | "string_free" => {
                let cell = self.arg_cell(&args[0])?;
                *cell.borrow_mut() = Value::Str(Vec::new());
                Ok(Value::Int(0))
            }
            "string_len" | "str_len" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(Value::Int(match v {
                    Value::Str(bytes) => bytes.len() as i64,
                    _ => 0,
                }))
            }
            "string_as_str" | "string_slice" => {
                // Snapshot bytes; see vec_slice note.
                Ok(Value::Str(bytes_of(&self.eval(&args[0])?)))
            }
            "string_push_str" | "string_push" => {
                let cell = self.arg_cell(&args[0])?;
                let bytes = bytes_of(&self.eval(&args[1])?);
                let mut done = false;
                if let Value::Str(cur) = &mut *cell.borrow_mut() {
                    cur.extend_from_slice(&bytes);
                    done = true;
                }
                if canon == "string_push" {
                    Ok(Value::Unit)
                } else {
                    Ok(Value::Bool(done))
                }
            }
            "string_push_byte" => {
                let cell = self.arg_cell(&args[0])?;
                let b = self.eval(&args[1])?.as_int();
                let mut done = false;
                if let Value::Str(cur) = &mut *cell.borrow_mut() {
                    cur.push(b as u8);
                    done = true;
                }
                Ok(Value::Bool(done))
            }
            "string_push_char" => {
                let cell = self.arg_cell(&args[0])?;
                let v = deref(&self.eval(&args[1])?);
                let mut done = false;
                if let Value::Char(c) = v {
                    if let Value::Str(cur) = &mut *cell.borrow_mut() {
                        let mut buf = [0u8; 4];
                        cur.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                        done = true;
                    }
                }
                Ok(Value::Bool(done))
            }
            "string_byte" | "string_byte_at" => {
                let bytes = bytes_of(&self.eval(&args[0])?);
                let i = self.eval(&args[1])?.as_int();
                let found = usize::try_from(i)
                    .ok()
                    .and_then(|idx| bytes.get(idx))
                    .map(|b| Value::Int(*b as i64));
                match (canon, found) {
                    ("string_byte", f) => Ok(option_value(f)),
                    (_, Some(v)) => Ok(v),
                    _ => Err(format!("string_byte_at index {i} out of bounds trap")),
                }
            }
            "string_eq_str" => {
                let a = bytes_of(&self.eval(&args[0])?);
                let b = bytes_of(&self.eval(&args[1])?);
                Ok(Value::Bool(a == b))
            }
            "string_pop_byte" => {
                let cell = self.arg_cell(&args[0])?;
                let mut found = None;
                if let Value::Str(cur) = &mut *cell.borrow_mut() {
                    found = cur.pop().map(|b| Value::Int(b as i64));
                }
                Ok(option_value(found))
            }
            "string_truncate" => {
                let cell = self.arg_cell(&args[0])?;
                let n = self.eval(&args[1])?.as_int();
                if let Value::Str(cur) = &mut *cell.borrow_mut() {
                    if let Ok(len) = usize::try_from(n) {
                        cur.truncate(len);
                    }
                }
                // i64 result undocumented (new length assumed 0-safe:
                // corpus-probes carries the distinguishing case).
                Ok(Value::Int(0))
            }
            "string_char_count" | "str_char_count" => {
                let bytes = bytes_of(&self.eval(&args[0])?);
                Ok(Value::Int(decode_chars(&bytes).len() as i64))
            }
            "string_char_at" | "str_char_at" => {
                let bytes = bytes_of(&self.eval(&args[0])?);
                let i = self.eval(&args[1])?.as_int();
                let found = usize::try_from(i)
                    .ok()
                    .and_then(|idx| decode_chars(&bytes).get(idx).copied())
                    .map(Value::Char);
                Ok(option_value(found))
            }
            "string_utf8_valid" | "str_utf8_valid" => {
                let bytes = bytes_of(&self.eval(&args[0])?);
                Ok(Value::Bool(std::str::from_utf8(&bytes).is_ok()))
            }
            // ---- Map ----
            "map_new" => Ok(Value::Map(Vec::new())),
            "map_init" | "map_clear" | "map_free" => {
                let cell = self.arg_cell(&args[0])?;
                *cell.borrow_mut() = Value::Map(Vec::new());
                Ok(Value::Int(0))
            }
            "map_len" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(Value::Int(match v {
                    Value::Map(entries) => entries.len() as i64,
                    _ => 0,
                }))
            }
            "map_get" | "map_contains" => {
                let v = deref(&self.eval(&args[0])?);
                let key = deref(&self.eval(&args[1])?);
                let found = match v {
                    Value::Map(entries) => entries
                        .iter()
                        .find(|(k, _)| key_eq(k, &key))
                        .map(|(_, c)| c.borrow().clone()),
                    _ => None,
                };
                if canon == "map_contains" {
                    Ok(Value::Bool(found.is_some()))
                } else {
                    Ok(option_value(found))
                }
            }
            "map_put" | "map_put_ref" => {
                let cell = self.arg_cell(&args[0])?;
                let key = deref(&self.eval(&args[1])?);
                let value = if canon == "map_put_ref" {
                    let src = self.arg_cell(&args[2])?;
                    let v = src.borrow().clone();
                    *src.borrow_mut() = Value::Int(0);
                    v
                } else {
                    deref(&self.eval(&args[2])?)
                };
                let mut done = false;
                if let Value::Map(entries) = &mut *cell.borrow_mut() {
                    if let Some((_, slot)) = entries.iter_mut().find(|(k, _)| key_eq(k, &key)) {
                        *slot.borrow_mut() = value;
                    } else {
                        entries.push((key, Rc::new(RefCell::new(value))));
                    }
                    done = true;
                }
                Ok(Value::Bool(done))
            }
            "map_remove" | "map_get_ref" => {
                let cell = self.arg_cell(&args[0])?;
                let key = deref(&self.eval(&args[1])?);
                let dst = if canon == "map_get_ref" {
                    Some(self.arg_cell(&args[2])?)
                } else {
                    None
                };
                let mut done = false;
                if let Value::Map(entries) = &mut *cell.borrow_mut() {
                    if let Some(pos) = entries.iter().position(|(k, _)| key_eq(k, &key)) {
                        let (_, slot) = entries.remove(pos);
                        if let Some(dst) = dst {
                            *dst.borrow_mut() = slot.borrow().clone();
                        }
                        done = true;
                    }
                }
                Ok(Value::Bool(done))
            }
            // ---- Box / Cell / Pin / Phantom ----
            "box_new" => Ok(Value::Boxed(None)),
            "box_init" | "box_set" => {
                let cell = self.arg_cell(&args[0])?;
                let x = self.eval(&args[1])?.as_int();
                let mut done = false;
                if let Value::Boxed(slot) = &mut *cell.borrow_mut() {
                    if canon == "box_init" || slot.is_some() {
                        *slot = Some(x);
                        done = true;
                    }
                }
                Ok(Value::Bool(done))
            }
            "box_get" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(option_value(match v {
                    Value::Boxed(slot) => slot.map(Value::Int),
                    _ => None,
                }))
            }
            "box_free" => {
                let cell = self.arg_cell(&args[0])?;
                *cell.borrow_mut() = Value::Boxed(None);
                Ok(Value::Int(0))
            }
            "cell_new" => Ok(Value::CellOf(Rc::new(RefCell::new(self.eval(&args[0])?)))),
            "cell_get" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(match v {
                    Value::CellOf(cell) => cell.borrow().clone(),
                    other => other,
                })
            }
            "cell_set" => {
                let v = deref(&self.eval(&args[0])?);
                let x = self.eval(&args[1])?;
                if let Value::CellOf(cell) = v {
                    *cell.borrow_mut() = x;
                }
                Ok(Value::Int(0))
            }
            "pin_mut" | "pin_get_mut" | "pin_as_ref" => {
                // Identity model: Pin<P> wraps the reference unchanged.
                // Unpin checking is the checker's job (not modelled).
                let v = self.eval(&args[0])?;
                Ok(match v {
                    Value::Ref(cell) => cell.borrow().clone(),
                    other => other,
                })
            }
            "pin_box_new" => Ok(Value::Boxed(Some(self.eval(&args[0])?.as_int()))),
            "pin_box_get" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(option_value(match v {
                    Value::Boxed(slot) => slot.map(Value::Int),
                    _ => None,
                }))
            }
            "phantom_data" | "phantom_fn" | "phantom_pinned" => Ok(Value::Unit),
            // ---- math (domain errors are NaN, never a trap) ----
            "math_nan" => Ok(Value::Float(f64::NAN)),
            "math_pi" => Ok(Value::Float(std::f64::consts::PI)),
            "math_e" => Ok(Value::Float(std::f64::consts::E)),
            "math_abs" => Ok(Value::Float(self.eval(&args[0])?.as_float().abs())),
            "math_floor" => Ok(Value::Float(self.eval(&args[0])?.as_float().floor())),
            "math_ceil" => Ok(Value::Float(self.eval(&args[0])?.as_float().ceil())),
            "math_sqrt" => Ok(Value::Float(self.eval(&args[0])?.as_float().sqrt())),
            "math_exp" => Ok(Value::Float(self.eval(&args[0])?.as_float().exp())),
            "math_ln" | "math_log10" => {
                let x = self.eval(&args[0])?.as_float();
                // Pirbaba returns NaN for x <= 0 (Rust ln(0) is -inf).
                let v = if x <= 0.0 {
                    f64::NAN
                } else if canon == "math_ln" {
                    x.ln()
                } else {
                    x.log10()
                };
                Ok(Value::Float(v))
            }
            "math_pow" => {
                let x = self.eval(&args[0])?.as_float();
                let y = self.eval(&args[1])?.as_float();
                Ok(Value::Float(x.powf(y)))
            }
            "math_sin" => Ok(Value::Float(self.eval(&args[0])?.as_float().sin())),
            "math_cos" => Ok(Value::Float(self.eval(&args[0])?.as_float().cos())),
            "math_tan" => Ok(Value::Float(self.eval(&args[0])?.as_float().tan())),
            "math_atan" => Ok(Value::Float(self.eval(&args[0])?.as_float().atan())),
            "math_asin" => Ok(Value::Float(self.eval(&args[0])?.as_float().asin())),
            "math_acos" => Ok(Value::Float(self.eval(&args[0])?.as_float().acos())),
            "math_fact" => {
                let x = self.eval(&args[0])?.as_float();
                let v = if x < 0.0 || x.fract() != 0.0 || x > 170.0 {
                    f64::NAN
                } else {
                    let mut acc = 1.0f64;
                    let mut i = 2.0f64;
                    while i <= x {
                        acc *= i;
                        i += 1.0;
                    }
                    acc
                };
                Ok(Value::Float(v))
            }
            // ---- env (deterministic test environment) ----
            "env_get" | "home_dir" => {
                let name = if canon == "home_dir" {
                    "HOME".to_string()
                } else {
                    self.eval(&args[0])?.display()
                };
                let out = self.arg_cell(&args[args.len() - 1])?;
                match self.env_lookup(&name) {
                    Some(value) => {
                        *out.borrow_mut() = Value::Str(value);
                        Ok(Value::Bool(true))
                    }
                    None => Ok(Value::Bool(false)),
                }
            }
            "temp_dir" => {
                let out = self.arg_cell(&args[0])?;
                let value = self
                    .env_lookup("TMPDIR")
                    .unwrap_or_else(|| b"/tmp".to_vec());
                *out.borrow_mut() = Value::Str(value);
                Ok(Value::Bool(true))
            }
            "env_set" => {
                let name = self.eval(&args[0])?.display();
                let value = bytes_of(&self.eval(&args[1])?);
                if name.is_empty() || name.contains('=') || name.contains('\0') {
                    return Ok(Value::Bool(false));
                }
                match self.env_overlay.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, slot)) => *slot = Some(value),
                    None => self.env_overlay.push((name, Some(value))),
                }
                self.env_gen += 1;
                Ok(Value::Bool(true))
            }
            "env_remove" => {
                let name = self.eval(&args[0])?.display();
                let was_present = self.env_lookup(&name).is_some();
                match self.env_overlay.iter_mut().find(|(n, _)| *n == name) {
                    Some((_, slot)) => *slot = None,
                    None => self.env_overlay.push((name, None)),
                }
                if was_present {
                    self.env_gen += 1;
                }
                Ok(Value::Bool(was_present))
            }
            "env_has" => {
                let name = self.eval(&args[0])?.display();
                Ok(Value::Bool(self.env_lookup(&name).is_some()))
            }
            "env_count" => Ok(Value::Int(
                self.env_overlay.iter().filter(|(_, v)| v.is_some()).count() as i64,
            )),
            "env_vars" => {
                let cell = self.arg_cell(&args[0])?;
                let mut entries: Vec<Vec<u8>> = self
                    .env_overlay
                    .iter()
                    .filter_map(|(n, v)| {
                        v.as_ref().map(|value| {
                            let mut e = n.clone().into_bytes();
                            e.push(b'=');
                            e.extend_from_slice(value);
                            e
                        })
                    })
                    .collect();
                entries.sort();
                let count = entries.len() as i64;
                if let Value::Array(elems) = &mut *cell.borrow_mut() {
                    for e in entries {
                        elems.push(Rc::new(RefCell::new(Value::Str(e))));
                    }
                }
                Ok(result_value(Ok(count)))
            }
            "env_overlay_state" => {
                let name = self.eval(&args[0])?.display();
                let state = match self.env_overlay.iter().find(|(n, _)| *n == name) {
                    Some((_, Some(_))) => 1,
                    Some((_, None)) => 2,
                    None => 0,
                };
                Ok(Value::Int(state))
            }
            "env_generation" => Ok(Value::Int(self.env_gen)),
            "is_terminal" => {
                let _ = self.eval(&args[0])?;
                Ok(Value::Bool(false))
            }
            "stdin_is_terminal" | "stdout_is_terminal" | "stderr_is_terminal" => {
                Ok(Value::Bool(false))
            }
            "terminal_width" | "terminal_height" => {
                let _ = self.eval(&args[0])?;
                Ok(Value::Int(0))
            }
            // ---- file (real filesystem) ----
            "file_write" => {
                let path = bytes_of(&self.eval(&args[0])?);
                let content = bytes_of(&self.eval(&args[1])?);
                let r = std::fs::write(path_from_bytes(&path), &content)
                    .map(|()| content.len() as i64)
                    .map_err(|e| -(e.raw_os_error().unwrap_or(1) as i64));
                Ok(result_value(r))
            }
            "file_read" => {
                let path = bytes_of(&self.eval(&args[0])?);
                let out = self.arg_cell(&args[1])?;
                match std::fs::read(path_from_bytes(&path)) {
                    Ok(bytes) => {
                        let n = bytes.len() as i64;
                        if let Value::Str(cur) = &mut *out.borrow_mut() {
                            cur.extend_from_slice(&bytes);
                        } else {
                            *out.borrow_mut() = Value::Str(bytes);
                        }
                        Ok(result_value(Ok(n)))
                    }
                    Err(e) => Ok(result_value(Err(-(e.raw_os_error().unwrap_or(1) as i64)))),
                }
            }
            "file_exists" => {
                let path = bytes_of(&self.eval(&args[0])?);
                Ok(Value::Bool(path_from_bytes(&path).exists()))
            }
            "file_remove" => {
                let path = bytes_of(&self.eval(&args[0])?);
                Ok(Value::Bool(
                    std::fs::remove_file(path_from_bytes(&path)).is_ok(),
                ))
            }
            // ---- unicode ----
            "unicode_version" => Ok(Value::Str(b"15.0.0".to_vec())),
            "unicode_utf8_len" => {
                let cp = self.eval(&args[0])?.as_int();
                let n = u32::try_from(cp)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.len_utf8() as i64)
                    .unwrap_or(0);
                Ok(Value::Int(n))
            }
            "unicode_is_alpha" | "unicode_is_digit" | "unicode_is_alnum" | "unicode_is_space"
            | "unicode_is_upper" | "unicode_is_lower" | "unicode_is_mark" | "unicode_is_word" => {
                let cp = self.eval(&args[0])?.as_int();
                let c = u32::try_from(cp).ok().and_then(char::from_u32);
                let yes = match (canon, c) {
                    (_, None) => false,
                    ("unicode_is_alpha", Some(c)) => c.is_alphabetic(),
                    ("unicode_is_digit", Some(c)) => is_nd_digit(c),
                    ("unicode_is_alnum", Some(c)) => c.is_alphabetic() || is_nd_digit(c),
                    ("unicode_is_space", Some(c)) => c.is_whitespace(),
                    ("unicode_is_upper", Some(c)) => c.is_uppercase(),
                    ("unicode_is_lower", Some(c)) => c.is_lowercase(),
                    ("unicode_is_mark", Some(c)) => is_mark(c),
                    (_, Some(c)) => c.is_alphabetic() || is_nd_digit(c) || is_mark(c) || c == '_',
                };
                Ok(Value::Bool(yes))
            }
            "unicode_to_lower" | "unicode_to_upper" => {
                let cp = self.eval(&args[0])?.as_int();
                let mapped = u32::try_from(cp)
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| simple_case(c, canon == "unicode_to_lower"))
                    .map(|c| c as i64)
                    .unwrap_or(cp);
                Ok(Value::Int(mapped))
            }
            "string_lowercase" | "string_uppercase" | "str_lowercase" | "str_uppercase" => {
                let src = bytes_of(&self.eval(&args[0])?);
                let dst = self.arg_cell(&args[1])?;
                let lower = canon.ends_with("lowercase");
                let mut out = Vec::new();
                for c in decode_chars(&src) {
                    let m = simple_case(c, lower);
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(m.encode_utf8(&mut buf).as_bytes());
                }
                *dst.borrow_mut() = Value::Str(out);
                Ok(Value::Bool(true))
            }
            _ => Err(format!(
                "std function `{name}` is not modelled in pirbaba-ref \
                 Phase 2 (diagnostic stub, see docs/STD_FIDELITY.md)"
            )),
        }
    }
}

/// Bytes of a string-ish value (through references); other values use
/// their display form, matching Phase 1 print behaviour.
pub fn bytes_of(v: &Value) -> Vec<u8> {
    match deref(v) {
        Value::Str(bytes) => bytes,
        other => other.display().into_bytes(),
    }
}

pub fn option_value(v: Option<Value>) -> Value {
    match v {
        Some(inner) => Value::Enum("Option".into(), "Some".into(), Some(Box::new(inner))),
        None => Value::Enum("Option".into(), "None".into(), None),
    }
}

pub fn result_value(r: Result<i64, i64>) -> Value {
    match r {
        Ok(n) => Value::Enum("Result".into(), "Ok".into(), Some(Box::new(Value::Int(n)))),
        Err(e) => Value::Enum("Result".into(), "Err".into(), Some(Box::new(Value::Int(e)))),
    }
}

/// Scalar map-key equality: i64/bool/char keys never collide across
/// kinds (bool true is not i64 1).
fn key_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Int(x), Value::Int(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Char(x), Value::Char(y)) => x == y,
        _ => false,
    }
}

/// Decode UTF-8 bytes to chars; each invalid byte becomes one U+FFFD
/// advancing one byte (documented Pirbaba behaviour).
pub fn decode_chars(bytes: &[u8]) -> Vec<char> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        match std::str::from_utf8(rest) {
            Ok(s) => {
                out.extend(s.chars());
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    if let Ok(s) = std::str::from_utf8(&rest[..valid]) {
                        out.extend(s.chars());
                    }
                    rest = &rest[valid..];
                } else {
                    out.push('\u{FFFD}');
                    rest = &rest[1..];
                }
            }
        }
    }
    out
}

/// Simple 1:1 case mapping: multi-char folds stay unchanged
/// (documented Pirbaba limit, e.g. ß and İ).
fn simple_case(c: char, lower: bool) -> char {
    let folded: Vec<char> = if lower {
        c.to_lowercase().collect()
    } else {
        c.to_uppercase().collect()
    };
    match (folded.first().copied(), folded.get(1).copied()) {
        (Some(m), None) => m,
        _ => c,
    }
}

/// Nd (decimal number) approximation: ASCII plus the major Indic /
/// Arabic-Indic digit blocks. Full table is Unicode 15.0.0 in std;
/// this stub covers documented Bangla digits and common scripts.
fn is_nd_digit(c: char) -> bool {
    matches!(c,
        '0'..='9'
        | '\u{660}'..='\u{669}'
        | '\u{6F0}'..='\u{6F9}'
        | '\u{7C0}'..='\u{7C9}'
        | '\u{966}'..='\u{96F}'
        | '\u{9E6}'..='\u{9EF}'
        | '\u{A66}'..='\u{A6F}'
        | '\u{AE6}'..='\u{AEF}'
        | '\u{B66}'..='\u{B6F}'
        | '\u{BE6}'..='\u{BEF}'
        | '\u{C66}'..='\u{C6F}'
        | '\u{CE6}'..='\u{CEF}'
        | '\u{D66}'..='\u{D6F}'
        | '\u{DE6}'..='\u{DEF}'
        | '\u{E50}'..='\u{E59}'
        | '\u{ED0}'..='\u{ED9}'
        | '\u{F20}'..='\u{F29}'
        | '\u{1040}'..='\u{1049}'
        | '\u{17E0}'..='\u{17E9}'
        | '\u{1810}'..='\u{1819}'
        | '\u{1946}'..='\u{194F}'
        | '\u{19D0}'..='\u{19D9}'
        | '\u{1A80}'..='\u{1A89}'
        | '\u{1A90}'..='\u{1A99}'
        | '\u{1B50}'..='\u{1B59}'
        | '\u{1BB0}'..='\u{1BB9}'
        | '\u{1C40}'..='\u{1C49}'
        | '\u{1C50}'..='\u{1C59}'
        | '\u{A620}'..='\u{A629}'
        | '\u{A8D0}'..='\u{A8D9}'
        | '\u{A900}'..='\u{A909}'
        | '\u{A9D0}'..='\u{A9D9}'
        | '\u{A9F0}'..='\u{A9F9}'
        | '\u{AA50}'..='\u{AA59}'
        | '\u{ABF0}'..='\u{ABF9}'
        | '\u{FF10}'..='\u{FF19}')
}

/// Mark (M*) approximation: common combining blocks incl. Bangla
/// vowel signs / virama. Full table is Unicode 15.0.0 in std.
fn is_mark(c: char) -> bool {
    matches!(c,
        '\u{300}'..='\u{36F}'
        | '\u{483}'..='\u{489}'
        | '\u{591}'..='\u{5BD}'
        | '\u{610}'..='\u{61A}'
        | '\u{64B}'..='\u{65F}'
        | '\u{93C}' | '\u{941}'..='\u{948}' | '\u{94D}'
        | '\u{951}'..='\u{954}' | '\u{962}'..='\u{963}'
        | '\u{981}' | '\u{9BC}' | '\u{9C1}'..='\u{9C4}' | '\u{9CD}'
        | '\u{9E2}'..='\u{9E3}'
        | '\u{20D0}'..='\u{20F0}'
        | '\u{FE20}'..='\u{FE2F}')
}

/// print_f64 shape: fixed 6 decimals, scientific outside
/// 0.0001..1e12, NaN/inf spelled out (exact Pirbaba spelling and
/// scientific digit count are probe items; see fidelity doc).
pub fn format_f64(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_string()
    } else if v.is_infinite() {
        if v > 0.0 {
            "inf".to_string()
        } else {
            "-inf".to_string()
        }
    } else if v == 0.0 || (0.0001..1e12).contains(&v.abs()) {
        format!("{v:.6}")
    } else {
        format!("{v:.6e}")
    }
}

fn path_from_bytes(bytes: &[u8]) -> std::path::PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        std::path::PathBuf::from(std::ffi::OsStr::from_bytes(bytes))
    }
    #[cfg(not(unix))]
    {
        std::path::PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
    }
}
pub fn deref(v: &Value) -> Value {
    match v {
        Value::Ref(cell) => cell.borrow().clone(),
        Value::Dyn { cell, .. } => cell.borrow().clone(),
        other => other.clone(),
    }
}

/// Follow nested dyn wrappers to the concrete receiver cell.
fn unwrap_dyn_cell(cell: &Cell) -> Cell {
    let inner = match &*cell.borrow() {
        Value::Dyn { cell: inner, .. } => Some(inner.clone()),
        _ => None,
    };
    match inner {
        Some(inner) => unwrap_dyn_cell(&inner),
        None => cell.clone(),
    }
}

/// Extract (trait, concrete cell) from a dyn value, possibly behind
/// a reference to the dyn holder.
fn extract_dyn(value: &Value) -> Option<(String, Cell)> {
    match value {
        Value::Dyn {
            trait_name, cell, ..
        } => Some((trait_name.clone(), unwrap_dyn_cell(cell))),
        Value::Ref(cell) => {
            let inner = cell.borrow().clone();
            extract_dyn(&inner)
        }
        _ => None,
    }
}

fn scalar_kind_of_type(ty: &Type) -> ScalarKind {
    match ty {
        Type::Named(n, _) => match n.as_str() {
            "bool" => ScalarKind::Bool,
            "f64" | "f32" => ScalarKind::Float,
            "char" => ScalarKind::Char,
            _ => ScalarKind::Int,
        },
        Type::Unit => ScalarKind::Unit,
        _ => ScalarKind::Int,
    }
}

/// Cancelled-task sentinel: the all-ones word (`-1`, `true` for
/// bool tasks, NaN bits for f64 tasks).
fn cancelled_sentinel(kind: ScalarKind) -> Value {
    match kind {
        ScalarKind::Bool => Value::Bool(true),
        ScalarKind::Float => Value::Float(f64::from_bits(u64::MAX)),
        ScalarKind::Unit => Value::Unit,
        ScalarKind::Int | ScalarKind::Char => Value::Int(-1),
    }
}

fn collect_future_ids(value: &Value, task_ids: &mut Vec<usize>, select_ids: &mut Vec<u64>) {
    match value {
        Value::Task(id) => task_ids.push(*id),
        Value::Future(kind) => {
            if let FutureKind::Select(id, arms) = &**kind {
                select_ids.push(*id);
                for arm in arms {
                    collect_future_ids(arm, task_ids, select_ids);
                }
            }
        }
        _ => {}
    }
}

fn same_future_handle(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Task(x), Value::Task(y)) => x == y,
        (Value::Future(x), Value::Future(y)) => match (&**x, &**y) {
            (FutureKind::Select(i, _), FutureKind::Select(j, _)) => i == j,
            _ => false,
        },
        _ => false,
    }
}

fn compare(l: &Value, r: &Value) -> i32 {
    let l = deref(l);
    let r = deref(r);
    if matches!(l, Value::Float(_)) || matches!(r, Value::Float(_)) {
        let (a, b) = (l.as_float(), r.as_float());
        if a < b {
            -1
        } else if a > b {
            1
        } else if a == b {
            0
        } else {
            1 // NaN unordered: treat as not-equal
        }
    } else if let (Value::Str(a), Value::Str(b)) = (&l, &r) {
        match a.cmp(b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    } else if let (Value::Bool(a), Value::Bool(b)) = (&l, &r) {
        match a.cmp(b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    } else {
        let (a, b) = (l.as_int(), r.as_int());
        if a < b {
            -1
        } else if a > b {
            1
        } else {
            0
        }
    }
}

fn pattern_matches(pat: &Pattern, v: &Value) -> bool {
    match pat {
        Pattern::Wildcard | Pattern::Binding(_, _) => true,
        Pattern::Literal(e) => match e {
            Expr::Int(n) => v.as_int() == *n,
            Expr::Bool(b) => matches!(v, Value::Bool(x) if x == b),
            Expr::Str(s) => matches!(v, Value::Str(x) if x.as_slice() == s.as_bytes()),
            Expr::Char(c) => matches!(v, Value::Char(x) if x == c),
            Expr::Unary(op, inner) if op == "-" => match &**inner {
                Expr::Int(n) => v.as_int() == -*n,
                _ => false,
            },
            _ => false,
        },
        Pattern::Ctor(name, _) => {
            let variant = name.rsplit("::").next().unwrap_or(name);
            matches!(v, Value::Enum(_, var, _) if var == variant)
        }
        Pattern::Tuple(_) => matches!(v, Value::Tuple(_)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_source;

    #[test]
    fn runs_fib_and_out_param() {
        let src = "fn fib(n: i64) -> i64 { if n < 2 { return n; } return fib(n-1) + fib(n-2); }
                   fn set(p: &mut i64, v: i64) { *p = v; }
                   fn main() -> i64 { let mut x: i64 = 0; set(&mut x, fib(10)); return x; }";
        let prog = parse_source(src).unwrap();
        let result = run(&prog);
        assert_eq!(result.exit_code, 55);
        assert!(result.trap.is_none());
    }

    #[test]
    fn traps_are_errors_not_panics() {
        let prog = parse_source("fn main() -> i64 { return 1 / 0; }").unwrap();
        let result = run(&prog);
        assert_eq!(result.exit_code, 101);
        assert!(result.trap.is_some());
    }

    fn run_src(src: &str) -> RunResult {
        let prog = parse_source(src).expect("parse");
        run(&prog)
    }

    #[test]
    fn std_map_string_box_vec_pop() {
        let src = "use std; fn main() -> i64 { let mut total: i64 = 0;
          let mut m: Map<i64, i64> = map_new::<i64, i64>();
          let a: i64 = map_init(&mut m);
          if map_put(&mut m, 7, 42) == true { total = total + 1; }
          if map_put(&mut m, 7, 43) == true { total = total + 1; }
          match map_get(&m, 7) { Some(x) => { if x == 43 { total = total + 1; } } None => { } }
          if map_contains(&m, 8) == false { total = total + 1; }
          if map_remove(&mut m, 7) == true { if map_len(&m) == 0 { total = total + 1; } }
          let mut s: String = string_new();
          if string_push_str(&mut s, \"pir\") == true { total = total + 1; }
          if string_push_byte(&mut s, 98) == true { total = total + 1; }
          if string_eq_str(&s, \"pirb\") == true { total = total + 1; }
          if string_char_count(&s) == 4 { total = total + 1; }
          let mut b: Box = box_new();
          if box_init(&mut b, 42) == true { total = total + 1; }
          match box_get(&b) { Some(x) => { if x == 42 { total = total + 1; } } None => { } }
          let mut v: Vec<i64> = vec_new::<i64>();
          let p: i64 = vec_push(&mut v, 9);
          match vec_pop(&mut v) { Some(x) => { if x == 9 { total = total + 1; } } None => { } }
          match vec_pop(&mut v) { Some(x) => { } None => { total = total + 1; } }
          return total; }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 13, "trap: {:?}", result.trap);
    }

    #[test]
    fn std_math_and_env_overlay() {
        let src = "use std; fn main() -> i64 { let mut total: i64 = 0;
          if math_sqrt(144.0) == 12.0 { total = total + 1; }
          if math_pow(2.0, 10.0) == 1024.0 { total = total + 1; }
          if math_floor(0.0 - 1.5) == 0.0 - 2.0 { total = total + 1; }
          if math_ceil(1.5) == 2.0 { total = total + 1; }
          if math_abs(0.0 - 3.0) == 3.0 { total = total + 1; }
          if math_pi() > 3.14 { if math_pi() < 3.15 { total = total + 1; } }
          if env_has(\"PIRBABA_REF_A2\") == false { total = total + 1; }
          if env_set(\"PIRBABA_REF_A2\", \"yes\") == true { total = total + 1; }
          let mut out: String = string_new();
          if env_get(\"PIRBABA_REF_A2\", &mut out) == true {
            if string_eq_str(&out, \"yes\") == true { total = total + 1; } }
          if env_remove(\"PIRBABA_REF_A2\") == true { total = total + 1; }
          if env_has(\"PIRBABA_REF_A2\") == false { total = total + 1; }
          return total; }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 11, "trap: {:?}", result.trap);
    }

    #[test]
    fn std_diagnostic_family_traps_not_panics() {
        let src = "use std; fn main() -> i64 { let x: i64 = json_parse(\"{}\"); return x; }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 101);
        assert!(result.trap.unwrap_or_default().contains("not modelled"));
    }

    #[test]
    fn std_file_roundtrip_real_fs() {
        let path = std::env::temp_dir().join("pirbaba-ref-a2-test.txt");
        let _ = std::fs::remove_file(&path);
        let shown = path.to_string_lossy().replace('\\', "/");
        let src = format!(
            "use std; fn main() -> i64 {{ let mut total: i64 = 0;
              match file_write(\"{shown}\", \"hello\") {{ Ok(n) => {{ if n == 5 {{ total = total + 1; }} }} Err(e) => {{ }} }}
              if file_exists(\"{shown}\") == true {{ total = total + 1; }}
              let mut content: String = string_new();
              match file_read(\"{shown}\", &mut content) {{ Ok(n) => {{ if n == 5 {{ total = total + 1; }} }} Err(e) => {{ }} }}
              if string_eq_str(&content, \"hello\") == true {{ total = total + 1; }}
              if file_remove(\"{shown}\") == true {{ total = total + 1; }}
              return total; }}"
        );
        let result = run_src(&src);
        assert_eq!(result.exit_code, 5, "trap: {:?}", result.trap);
        assert!(!path.exists());
    }

    #[test]
    fn std_banglish_aliases_run() {
        let src = "byabohar std; kaj mul() -> songkhya {
          dhoro bodlano v: vektor<songkhya> = vektor_notun::<songkhya>();
          dhoro p: songkhya = vektor_dhokao(&bodlano v, 42);
          jodi vektor_doirgho(&v) == 1 { ferot 42; }
          ferot 0; }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42, "trap: {:?}", result.trap);
    }

    #[test]
    fn async_lazy_spawn_and_block_on() {
        // Body must not run until driven: "main" prints before "task".
        let src = "use std;
                   async fn mark(x: i64) -> i64 { println(\"task\"); return x; }
                   fn main() -> i64 {
                     let t: Task<i64> = spawn_task(mark(40));
                     println(\"main\");
                     let v: i64 = block_on(t);
                     return v + 2;
                   }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        assert_eq!(result.stdout, "main\ntask\n");
        // Never driven: body never runs.
        let src = "use std;
                   async fn mark(x: i64) -> i64 { println(\"task\"); return x; }
                   fn main() -> i64 {
                     let fut: Future<i64> = mark(1);
                     forget(fut);
                     return 42;
                   }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42);
        assert_eq!(result.stdout, "");
    }

    #[test]
    fn async_await_yield_sleep_select_cancel_drop() {
        let src = "async fn f() -> i64 {
                     let a: i64 = await yield_task();
                     let b: i64 = await sleep_task(7);
                     let c: i64 = await ready_task(35);
                     return a + b + c;
                   }
                   fn main() -> i64 { return block_on(f()); }";
        assert_eq!(run_src(src).exit_code, 42);
        // select: ready arm wins over yield; earliest ready wins ties.
        let src = "fn main() -> i64 {
                     let a: i64 = block_on(select2(yield_task(), ready_task(40)));
                     let b: i64 = block_on(select3(ready_task(1), ready_task(2), yield_task()));
                     return a + b + 1;
                   }";
        assert_eq!(run_src(src).exit_code, 42);
        // cancel before drive: body never runs, sentinel -1, second
        // cancel returns 0; cancelling a completed task is a no-op.
        let src = "use std;
                   async fn mark(x: i64) -> i64 { println(\"task\"); return x; }
                   fn main() -> i64 {
                     let t: Task<i64> = spawn_task(mark(9));
                     let c1: i64 = cancel_task(t);
                     let c2: i64 = cancel_task(t);
                     let v: i64 = block_on(t);
                     let u: Task<i64> = spawn_task(mark(3));
                     let w: i64 = block_on(u);
                     let c3: i64 = cancel_task(u);
                     if c1 == 1 { if c2 == 0 { if v == 0 - 1 { if c3 == 0 { return w + 39; } } } }
                     return 1;
                   }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        assert_eq!(result.stdout, "task\n");
        // drop-cancel: spawned task local dropped at scope exit.
        let src = "use std;
                   async fn mark(x: i64) -> i64 { println(\"task\"); return x; }
                   fn main() -> i64 {
                     { let t: Task<i64> = spawn_task(mark(9)); }
                     let u: Task<i64> = spawn_task(mark(42));
                     return block_on(u);
                   }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        assert_eq!(result.stdout, "task\n");
        // forget detaches: task still runs when executor is driven.
        let src = "use std;
                   async fn mark(x: i64) -> i64 { println(\"task\"); return x; }
                   async fn driver() -> i64 { let y: i64 = await yield_task(); return y + 42; }
                   fn main() -> i64 {
                     let t: Task<i64> = spawn_task(mark(9));
                     forget(t);
                     return block_on(driver());
                   }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        assert_eq!(result.stdout, "task\n");
    }

    #[test]
    fn async_nested_await_task_and_returned_handles() {
        let src = "async fn inner(x: i64) -> i64 { return x + 1; }
                   async fn outer(x: i64) -> i64 {
                     let t: Task<i64> = spawn_task(inner(x));
                     let v: i64 = await t;
                     return v * 2;
                   }
                   fn make_task() -> Task<i64> {
                     let t: Task<i64> = spawn_task(inner(20));
                     return t;
                   }
                   fn main() -> i64 {
                     let a: i64 = block_on(outer(10));
                     let b: i64 = block_on(make_task());
                     return a + b - 1;
                   }";
        assert_eq!(run_src(src).exit_code, 42);
    }

    #[test]
    fn dyn_dispatch_uses_trait_impl_not_inherent() {
        let src = "trait Shape { fn area(&self) -> i64; fn grow(&mut self) -> i64; }
                   struct Square { side: i64 }
                   struct Rect { w: i64, h: i64 }
                   impl Square { fn area(&self) -> i64 { return 1000; } }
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
                     let g: i64 = e.grow();
                     if t == 37 { if g == 6 { if sq.side == 6 { return 42; } } }
                     return 1;
                   }";
        let result = run_src(src);
        assert_eq!(result.exit_code, 42, "{:?}", result.trap);
        // Return-position coercion to &dyn.
        let src = "trait Shape { fn area(&self) -> i64; }
                   struct Square { side: i64 }
                   impl Shape for Square {
                     fn area(&self) -> i64 { return self.side * self.side; }
                   }
                   fn as_shape(sq: &Square) -> &dyn Shape { return sq; }
                   fn main() -> i64 {
                     let sq: Square = Square { side: 6 };
                     let d: &dyn Shape = as_shape(&sq);
                     return d.area() + 6;
                   }";
        assert_eq!(run_src(src).exit_code, 42);
    }
}
