//! Tree-walking interpreter for the Phase 1 core subset.
//! Deterministic, step-limited, never panics on checked programs;
//! runtime traps (overflow, bounds, division by zero) mirror
//! Pirbaba's exit-101 trap semantics as `Trap` errors.

use crate::ast::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

pub type Cell = Rc<RefCell<Value>>;

#[derive(Clone)]
pub enum Value {
    Int(i64),
    Bool(bool),
    Float(f64),
    Char(char),
    Str(String),
    Struct(String, Vec<(String, Cell)>),
    Enum(String, String, Option<Box<Value>>), // enum, variant, payload
    Array(Vec<Cell>),
    Tuple(Vec<Value>),
    Ref(Cell),
    Closure {
        params: Vec<Param>,
        body: Vec<Stmt>,
        env: Vec<HashMap<String, Cell>>,
    },
    FnRef(String),
    Unit,
}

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
            _ => 0,
        }
    }

    pub fn as_float(&self) -> f64 {
        match self {
            Value::Float(v) => *v,
            Value::Int(v) => *v as f64,
            Value::Ref(cell) => cell.borrow().as_float(),
            _ => 0.0,
        }
    }

    pub fn display(&self) -> String {
        match self {
            Value::Int(v) => v.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Float(v) => format!("{v:.6}"),
            Value::Str(s) => s.clone(),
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
                let inner: Vec<String> =
                    elems.iter().map(|c| c.borrow().display()).collect();
                format!("[{}]", inner.join(", "))
            }
            Value::Tuple(elems) => {
                let inner: Vec<String> = elems.iter().map(|v| v.display()).collect();
                format!("({})", inner.join(", "))
            }
            Value::Closure { .. } | Value::FnRef(_) => "<fn>".to_string(),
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
    scopes: Vec<HashMap<String, Cell>>,
    pub stdout: String,
    steps: u64,
    depth: usize,
    defers: Vec<Vec<Expr>>,
    pending: Option<Flow>,
}

const MAX_STEPS: u64 = 20_000_000;
const MAX_DEPTH: usize = 2000;

pub struct RunResult {
    pub exit_code: i64,
    pub stdout: String,
    pub trap: Option<String>,
}

pub fn run(prog: &Program) -> RunResult {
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
    for tr in &prog.traits {
        for m in &tr.methods {
            if m.body.is_some() {
                methods.entry(("*".to_string(), m.name.clone())).or_insert(m);
            }
        }
    }
    let mut interp = Interp {
        prog,
        fns,
        methods,
        scopes: vec![HashMap::new()],
        stdout: String::new(),
        steps: 0,
        depth: 0,
        defers: Vec::new(),
        pending: None,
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
        if self.steps > MAX_STEPS {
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
            if let Some(cell) = saved_scopes
                .iter()
                .rev()
                .find_map(|s| s.get(name).cloned())
            {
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
        result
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
        self.scopes.pop();
        flow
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
            Stmt::Let { pat, init, .. } => {
                let value = match init {
                    Some(e) => match self.eval(e) {
                        Ok(v) => v,
                        Err(msg) => return Flow::Trap(msg),
                    },
                    None => Value::Unit,
                };
                self.bind_pattern(pat, value);
                Flow::Normal
            }
            Stmt::Assign { target, op, value, .. } => {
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
                for (sub, v) in subs.iter().zip(elems.into_iter()) {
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
                        if let Some((_, fcell)) =
                            fields.iter().find(|(n, _)| n == field)
                        {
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
                                if let Some((_, fcell)) =
                                    fields.iter().find(|(n, _)| n == field)
                                {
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
                        let idx: usize = field
                            .parse()
                            .map_err(|_| "bad tuple lane".to_string())?;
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
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::Char(c) => Ok(Value::Char(*c)),
            Expr::Unit => Ok(Value::Unit),
            Expr::Name(name) => {
                if let Some(cell) = self.lookup_cell(name) {
                    Ok(cell.borrow().clone())
                } else if name == "None" {
                    Ok(Value::Enum(
                        "Option".to_string(),
                        "None".to_string(),
                        None,
                    ))
                } else if self.fns.contains_key(name) {
                    Ok(Value::FnRef(name.clone()))
                } else {
                    Err(format!("unknown name `{name}`"))
                }
            }
            Expr::Path(parts) => {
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
                        other => Ok(other),
                    },
                    "await" => Ok(v),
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
                Ok(cell.borrow().clone())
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
                    Value::Str(s) => {
                        let bytes = s.as_bytes();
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
                    Value::Array(elems) => {
                        elems.iter().map(|c| c.borrow().clone()).collect()
                    }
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
                                self.scopes.pop();
                                return result;
                            }
                            Ok(false) => {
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
                    Type::Named(n, _) if n == "f64" || n == "f32" => {
                        Value::Float(v.as_float())
                    }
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
            Expr::MacroCall(name, _) => {
                match crate::parser::expand_macro(name) {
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
                }
            }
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
                        return Ok(Value::Enum(
                            enum_name.to_string(),
                            name.clone(),
                            payload,
                        ));
                    }
                    _ => {}
                }
                if let Some(f) = self.fns.get(name).copied() {
                    let vs = self.eval_args(args)?;
                    return self.call_fn(f, vs, None);
                }
                if crate::check::builtin_arity(name).is_some() {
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
                        let vs = self.eval_args(args)?;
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
                let vs = self.eval_args(args)?;
                self.call_fn(f, vs, None)
            }
            Value::Closure { params, body, env } => {
                let vs = self.eval_args(args)?;
                let saved = std::mem::replace(&mut self.scopes, env);
                self.scopes.push(HashMap::new());
                for (p, v) in params.iter().zip(vs.into_iter()) {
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

    fn eval_method(
        &mut self,
        recv: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Result<Value, String> {
        if name == "len" {
            let v = deref(&self.eval(recv)?);
            return Ok(Value::Int(match v {
                Value::Str(s) => s.len() as i64,
                Value::Array(elems) => elems.len() as i64,
                _ => 0,
            }));
        }
        let recv_cell = self.place_cell(recv).ok();
        let recv_v = self.eval(recv)?;
        let type_name = match deref(&recv_v) {
            Value::Struct(n, _) => n,
            Value::Enum(n, _, _) => n,
            Value::Str(_) => "String".to_string(),
            Value::Array(_) => "Vec".to_string(),
            _ => String::new(),
        };
        let method = self
            .methods
            .get(&(type_name.clone(), name.to_string()))
            .copied()
            .or_else(|| self.methods.get(&("*".to_string(), name.to_string())).copied());
        if let Some(m) = method {
            let vs = self.eval_args(args)?;
            return self.call_fn(m, vs, recv_cell);
        }
        // std method stubs (Phase 1 subset)
        match (type_name.as_str(), name) {
            ("String", "push_str") | ("String", "push") => {
                if let (Some(cell), Some(arg)) = (recv_cell, args.first()) {
                    let s = self.eval(arg)?.display();
                    let mut b = cell.borrow_mut();
                    if let Value::Str(cur) = &mut *b {
                        cur.push_str(&s);
                    }
                }
                Ok(Value::Unit)
            }
            ("Vec", "push") => {
                if let (Some(cell), Some(arg)) = (recv_cell, args.first()) {
                    let v = self.eval(arg)?;
                    let mut b = cell.borrow_mut();
                    let target = match &mut *b {
                        Value::Array(elems) => Some(elems),
                        Value::Ref(inner) => {
                            // handled below via clone
                            let _ = inner;
                            None
                        }
                        _ => None,
                    };
                    if let Some(elems) = target {
                        elems.push(Rc::new(RefCell::new(v)));
                    }
                }
                Ok(Value::Unit)
            }
            ("Vec", "pop") => {
                if let Some(cell) = recv_cell {
                    let mut b = cell.borrow_mut();
                    if let Value::Array(elems) = &mut *b {
                        if let Some(c) = elems.pop() {
                            return Ok(c.borrow().clone());
                        }
                    }
                }
                Ok(Value::Unit)
            }
            _ => Err(format!(
                "no method `{name}` on `{type_name}` (Phase 1 subset)"
            )),
        }
    }

    fn call_builtin(&mut self, name: &str, args: &[Expr]) -> Result<Value, String> {
        match name {
            "print" | "eprint" => {
                if let Some(a) = args.first() {
                    let s = self.eval(a)?.display();
                    self.stdout.push_str(&s);
                }
                Ok(Value::Int(0))
            }
            "println" | "eprintln" => {
                if let Some(a) = args.first() {
                    let s = self.eval(a)?.display();
                    self.stdout.push_str(&s);
                }
                self.stdout.push('\n');
                Ok(Value::Int(0))
            }
            "print_i64" | "print_f64" | "print_bool" => {
                let v = self.eval(&args[0])?;
                self.stdout.push_str(&v.display());
                Ok(Value::Int(0))
            }
            "println_i64" | "println_f64" | "println_bool" => {
                let v = self.eval(&args[0])?;
                self.stdout.push_str(&v.display());
                self.stdout.push('\n');
                Ok(Value::Int(0))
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
                Ok(Value::Int(match name {
                    "wrapping_add" => a.wrapping_add(b),
                    "wrapping_sub" => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                }))
            }
            "wrapping_neg" => Ok(Value::Int(self.eval(&args[0])?.as_int().wrapping_neg())),
            "wrapping_shl" | "wrapping_shr" => {
                let a = self.eval(&args[0])?.as_int();
                let b = (self.eval(&args[1])?.as_int() & 63) as u32;
                Ok(Value::Int(if name == "wrapping_shl" {
                    a.wrapping_shl(b)
                } else {
                    a.wrapping_shr(b)
                }))
            }
            "checked_add" | "checked_sub" | "checked_mul" => {
                let a = self.eval(&args[0])?.as_int();
                let b = self.eval(&args[1])?.as_int();
                let r = match name {
                    "checked_add" => a.checked_add(b),
                    "checked_sub" => a.checked_sub(b),
                    _ => a.checked_mul(b),
                };
                Ok(match r {
                    Some(v) => Value::Enum(
                        "Option".into(),
                        "Some".into(),
                        Some(Box::new(Value::Int(v))),
                    ),
                    None => Value::Enum("Option".into(), "None".into(), None),
                })
            }
            "string_new" => Ok(Value::Str(String::new())),
            "string_len" | "str_len" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(Value::Int(match v {
                    Value::Str(s) => s.len() as i64,
                    _ => 0,
                }))
            }
            "string_push" | "string_push_str" => {
                // string_push(&mut s, "...") style: mutate through ref
                let target = self.eval(&args[0])?;
                let s = self.eval(&args[1])?.display();
                if let Value::Ref(cell) = target {
                    let mut b = cell.borrow_mut();
                    if let Value::Str(cur) = &mut *b {
                        cur.push_str(&s);
                    }
                }
                Ok(Value::Unit)
            }
            "vec_new" => Ok(Value::Array(Vec::new())),
            "vec_init" => Ok(Value::Int(0)),
            "vec_free" => Ok(Value::Int(0)),
            "vec_get" => {
                let v = deref(&self.eval(&args[0])?);
                let i = self.eval(&args[1])?.as_int();
                match v {
                    Value::Array(elems) => {
                        if i < 0 || i as usize >= elems.len() {
                            Ok(Value::Enum("Option".into(), "None".into(), None))
                        } else {
                            Ok(Value::Enum(
                                "Option".into(),
                                "Some".into(),
                                Some(Box::new(elems[i as usize].borrow().clone())),
                            ))
                        }
                    }
                    _ => Err("vec_get on non-vec".into()),
                }
            }
            "vec_push" => {
                let target = self.eval(&args[0])?;
                let v = self.eval(&args[1])?;
                if let Value::Ref(cell) = target {
                    let mut b = cell.borrow_mut();
                    if let Value::Array(elems) = &mut *b {
                        elems.push(Rc::new(RefCell::new(v)));
                    }
                }
                Ok(Value::Int(0))
            }
            "vec_len" => {
                let v = deref(&self.eval(&args[0])?);
                Ok(Value::Int(match v {
                    Value::Array(elems) => elems.len() as i64,
                    _ => 0,
                }))
            }
            "vec_at" => {
                let v = deref(&self.eval(&args[0])?);
                let i = self.eval(&args[1])?.as_int();
                match v {
                    Value::Array(elems) => {
                        if i < 0 || i as usize >= elems.len() {
                            Err(format!("vec_at index {i} out of bounds trap"))
                        } else {
                            Ok(elems[i as usize].borrow().clone())
                        }
                    }
                    _ => Err("vec_at on non-vec".into()),
                }
            }
            "vec_pop" => {
                let target = self.eval(&args[0])?;
                if let Value::Ref(cell) = target {
                    let mut b = cell.borrow_mut();
                    if let Value::Array(elems) = &mut *b {
                        if let Some(c) = elems.pop() {
                            return Ok(c.borrow().clone());
                        }
                    }
                }
                Ok(Value::Unit)
            }
            "parse_i64" => {
                let s = self.eval(&args[0])?.display();
                Ok(match s.trim().parse::<i64>() {
                    Ok(v) => Value::Enum(
                        "Option".into(),
                        "Some".into(),
                        Some(Box::new(Value::Int(v))),
                    ),
                    Err(_) => Value::Enum("Option".into(), "None".into(), None),
                })
            }
            "parse_f64" => {
                let s = self.eval(&args[0])?.display();
                Ok(match s.trim().parse::<f64>() {
                    Ok(v) => Value::Enum(
                        "Option".into(),
                        "Some".into(),
                        Some(Box::new(Value::Float(v))),
                    ),
                    Err(_) => Value::Enum("Option".into(), "None".into(), None),
                })
            }
            "char_code" => Ok(Value::Int(self.eval(&args[0])?.as_int())),
            "char_of" | "char_from_code" => {
                let code = self.eval(&args[0])?.as_int();
                match char::from_u32(code as u32) {
                    Some(c) => {
                        if name == "char_from_code" {
                            Ok(Value::Enum(
                                "Option".into(),
                                "Some".into(),
                                Some(Box::new(Value::Char(c))),
                            ))
                        } else {
                            Ok(Value::Char(c))
                        }
                    }
                    None => {
                        if name == "char_from_code" {
                            Ok(Value::Enum("Option".into(), "None".into(), None))
                        } else {
                            Err("char_of invalid codepoint trap".into())
                        }
                    }
                }
            }
            "f64_bits" => Ok(Value::Int(self.eval(&args[0])?.as_float().to_bits() as i64)),
            "bits_f64" => Ok(Value::Float(f64::from_bits(
                self.eval(&args[0])?.as_int() as u64,
            ))),
            "argc" => Ok(Value::Int(0)),
            "forget" => Ok(Value::Unit),
            _ => Err(format!("builtin `{name}` not in Phase 1 subset")),
        }
    }
}

pub fn deref(v: &Value) -> Value {
    match v {
        Value::Ref(cell) => cell.borrow().clone(),
        other => other.clone(),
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
        match a.cmp(b) { std::cmp::Ordering::Less => -1, std::cmp::Ordering::Equal => 0, std::cmp::Ordering::Greater => 1 }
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
            Expr::Str(s) => matches!(v, Value::Str(x) if x == s),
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
}
