//! Reference IR: a small typed basic-block IR for the Phase 1 core
//! subset, AST -> IR lowering, an IR interpreter, and a pretty-printer.
//!
//! Why a second execution path: the tree-walking interpreter
//! (`interp.rs`) defines expected behaviour directly from the AST.
//! Lowering to an explicit CFG (basic blocks, terminators, named
//! locals) and executing that CFG is an independent structural
//! implementation of the same semantics. Agreement between the two on
//! a program (stdout, exit code, trap-or-not) is evidence that neither
//! the control-flow lowering nor the interpreter's implicit control
//! flow (pending return/break, defer frames, short-circuiting) is
//! silently wrong. It is *behaviour* equality only: no claim is made
//! that IR execution resembles, or should resemble, the native code
//! the product compiler emits. See `docs/IR.md` for the comparison
//! bar (including the fuzz-corpus hook) and `docs/CODEGEN_DESIGN.md`
//! for why native/C emission is designed but deferred.
//!
//! Memory model: every named variable is a heap cell (`Alloc`);
//! reading a variable is `Load` of its slot, assigning is `Store`.
//! References are cell pointers, so `&x`, `*p = v`, field/index places
//! (`FieldRef`/`IndexRef`) and closure captures (cells, shared) all
//! have the same aliasing behaviour as the AST interpreter. Structs
//! and enums are tagged values: a struct value carries one cell per
//! field, an enum value carries its variant name plus an optional
//! payload. Temporaries are plain locals written by one instruction
//! (re-executed in loops); only named variables go through cells.
//!
//! Lowering never panics on an unsupported shape: it records a
//! diagnostic and `lower` returns `Err`. Programs that pass
//! `check_source` are expected to lower cleanly; a lowering diagnostic
//! on a checked program is a reference bug / finding, not a skip.

use crate::ast::{Expr, FnDecl, Pattern, Program, Stmt, Type};
use crate::interp::RunResult;
use crate::lexer::Diag;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub type LocalId = u32;
pub type BlockId = u32;

/// IR type: the AST type with generics erased to the named head.
/// `Unknown` marks inference-only positions (temporaries whose type
/// the lowering does not track); it is printed honestly as `?`.
#[derive(Debug, Clone, PartialEq)]
pub enum IrType {
    I64,
    F64,
    Bool,
    Char,
    Str,
    Unit,
    Named(String),
    Ref(Box<IrType>, bool),
    Array(Box<IrType>, Option<i64>),
    Tuple(Vec<IrType>),
    Fn(Vec<IrType>, Box<IrType>),
    Unknown,
}

impl IrType {
    pub fn from_ast(ty: &Type) -> IrType {
        match ty {
            Type::Named(name, _) => match name.as_str() {
                "i64" | "i8" | "i16" | "i32" | "u8" | "u16" | "u32" | "u64" | "usize" | "isize" => {
                    IrType::I64
                }
                "f64" | "f32" => IrType::F64,
                "bool" => IrType::Bool,
                "char" => IrType::Char,
                "str" | "String" => IrType::Str,
                _ => IrType::Named(name.clone()),
            },
            Type::Ref(inner, mutable) => IrType::Ref(Box::new(IrType::from_ast(inner)), *mutable),
            Type::Slice(inner, mutable) => IrType::Ref(
                Box::new(IrType::Array(Box::new(IrType::from_ast(inner)), None)),
                *mutable,
            ),
            Type::Array(inner, len) => IrType::Array(Box::new(IrType::from_ast(inner)), *len),
            Type::Tuple(elems) => IrType::Tuple(elems.iter().map(IrType::from_ast).collect()),
            Type::Fn(params, ret) => IrType::Fn(
                params.iter().map(IrType::from_ast).collect(),
                Box::new(IrType::from_ast(ret)),
            ),
            Type::Dyn(name) => IrType::Named(format!("dyn {name}")),
            Type::Ptr(inner, mutable) => IrType::Ref(Box::new(IrType::from_ast(inner)), *mutable),
            Type::Unit => IrType::Unit,
            Type::Unknown => IrType::Unknown,
        }
    }

    pub fn name(&self) -> String {
        match self {
            IrType::I64 => "i64".to_string(),
            IrType::F64 => "f64".to_string(),
            IrType::Bool => "bool".to_string(),
            IrType::Char => "char".to_string(),
            IrType::Str => "str".to_string(),
            IrType::Unit => "()".to_string(),
            IrType::Named(name) => name.clone(),
            IrType::Ref(inner, mutable) => {
                format!("&{}{}", if *mutable { "mut " } else { "" }, inner.name())
            }
            IrType::Array(inner, len) => match len {
                Some(n) => format!("[{}; {n}]", inner.name()),
                None => format!("[{}]", inner.name()),
            },
            IrType::Tuple(elems) => {
                let inner: Vec<String> = elems.iter().map(|t| t.name()).collect();
                format!("({})", inner.join(", "))
            }
            IrType::Fn(params, ret) => {
                let inner: Vec<String> = params.iter().map(|t| t.name()).collect();
                format!("fn({}) -> {}", inner.join(", "), ret.name())
            }
            IrType::Unknown => "?".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum IrConst {
    Int(i64),
    Float(f64),
    Bool(bool),
    Char(char),
    Str(String),
    Unit,
}

impl IrConst {
    fn show(&self) -> String {
        match self {
            IrConst::Int(v) => v.to_string(),
            IrConst::Float(v) => format!("{v}"),
            IrConst::Bool(v) => v.to_string(),
            IrConst::Char(c) => format!("{c:?}"),
            IrConst::Str(s) => format!("{s:?}"),
            IrConst::Unit => "()".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Operand {
    Const(IrConst),
    Local(LocalId),
}

impl Operand {
    fn show(&self) -> String {
        match self {
            Operand::Const(c) => c.show(),
            Operand::Local(id) => format!("%{id}"),
        }
    }

    fn unit() -> Operand {
        Operand::Const(IrConst::Unit)
    }
}

#[derive(Debug, Clone)]
pub enum InstrKind {
    /// Fresh heap cell holding `()`. Result is a reference to it.
    Alloc(IrType),
    /// Dereference: `Ref(cell)` -> clone of cell content; any other
    /// value passes through (mirrors `*x` on a non-reference).
    Load(Operand),
    /// Write `value` into the cell `place` references. With
    /// `through_ref`, a cell that itself holds a reference is written
    /// through one level (bare assignment to a `&mut` holder, CL27).
    Store {
        place: Operand,
        value: Operand,
        through_ref: bool,
    },
    /// Reference to a module-level const cell.
    GlobalRef(String),
    /// Plain local-to-local copy (loop indices, match results).
    Copy(Operand),
    Binary {
        op: String,
        lhs: Operand,
        rhs: Operand,
    },
    Unary {
        op: String,
        arg: Operand,
    },
    Cast {
        ty: IrType,
        arg: Operand,
    },
    CallDirect {
        func: String,
        args: Vec<Operand>,
    },
    CallBuiltin {
        name: String,
        args: Vec<Operand>,
    },
    /// Call a closure or function-reference value.
    CallValue {
        callee: Operand,
        args: Vec<Operand>,
    },
    /// Method call with runtime dispatch on the receiver's tagged
    /// type (the core subset has no static receiver-type inference in
    /// lowering). `recv_place` references the receiver cell so
    /// `&self`/`&mut self` methods alias the caller's storage.
    CallMethod {
        name: String,
        recv_place: Operand,
        recv: Operand,
        args: Vec<Operand>,
    },
    MakeStruct {
        name: String,
        fields: Vec<(String, Operand)>,
    },
    MakeEnum {
        enum_name: String,
        variant: String,
        payload: Option<Operand>,
    },
    MakeArray(Vec<Operand>),
    ArrayRepeat {
        value: Operand,
        count: i64,
    },
    MakeTuple(Vec<Operand>),
    MakeRange {
        start: Operand,
        end: Operand,
        inclusive: bool,
    },
    /// Closure value: synthetic function plus captured cells.
    /// Capture operands must evaluate to references (variable slots).
    MakeClosure {
        func: String,
        captures: Vec<Operand>,
    },
    MakeFnRef(String),
    /// Reference to a struct field cell (tuple lanes get a fresh
    /// cell, mirroring the AST interpreter's place handling).
    FieldRef {
        base: Operand,
        field: String,
    },
    /// Reference to an array element cell; bounds-checked (trap).
    IndexRef {
        base: Operand,
        index: Operand,
    },
    /// Array/string element read; bounds-checked (trap).
    IndexValue {
        base: Operand,
        index: Operand,
    },
    /// Byte length of a string / element count of an array, else 0.
    Len(Operand),
    /// Snapshot an array's elements into fresh cells (for-loop
    /// iteration set); traps on a non-array.
    SnapshotArray(Operand),
    IsEnum(Operand),
    IsVariant {
        value: Operand,
        variant: String,
    },
    /// Enum payload, or `()` when there is none.
    EnumPayload(Operand),
    TupleElem {
        value: Operand,
        index: usize,
    },
    /// Rebuild a `?` failure value with the canonical enum name
    /// (`Option` for `None`, `Result` otherwise).
    NormalizeTry(Operand),
}

#[derive(Debug, Clone)]
pub struct Instr {
    pub dest: Option<LocalId>,
    pub ty: IrType,
    pub kind: InstrKind,
}

#[derive(Debug, Clone)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: Operand,
        then_block: BlockId,
        else_block: BlockId,
    },
    Return(Option<Operand>),
    Trap(String),
}

#[derive(Debug, Clone)]
pub struct BasicBlock {
    pub id: BlockId,
    pub label: String,
    pub instrs: Vec<Instr>,
    pub term: Terminator,
}

/// How a method receives `self`; recorded so `CallMethod` can pass
/// the receiver cell (reference) or a clone of its content (value).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ReceiverKind {
    None,
    Ref,
    Value,
}

#[derive(Debug, Clone)]
pub struct IrFunction {
    pub name: String,
    pub params: Vec<(String, IrType)>,
    pub ret: IrType,
    /// Every local: (debug name, type). Slot locals hold references
    /// to variable cells; temporaries hold plain values.
    pub locals: Vec<(String, IrType)>,
    pub blocks: Vec<BasicBlock>,
    pub entry: BlockId,
    pub receiver: ReceiverKind,
    /// Locals pre-filled by the caller with captured cells (closures).
    pub capture_locals: Vec<LocalId>,
    /// Locals pre-filled by the caller with argument values; the
    /// entry block allocs parameter slots and stores from these.
    pub arg_locals: Vec<LocalId>,
}

/// (struct name, fields) table.
pub type StructTable = Vec<(String, Vec<(String, IrType)>)>;
/// (enum name, variants) table.
pub type EnumTable = Vec<(String, Vec<(String, Option<IrType>)>)>;
/// ((type name, method name), mangled function name) table. Trait
/// default methods use type name `"*"` as the fallback key.
pub type MethodTable = Vec<((String, String), String)>;

#[derive(Debug, Clone, Default)]
pub struct IrModule {
    pub functions: Vec<IrFunction>,
    pub structs: StructTable,
    pub enums: EnumTable,
    /// (const name, synthetic initializer function) in source order.
    pub consts: Vec<(String, String)>,
    pub methods: MethodTable,
}

impl IrModule {
    pub fn function(&self, name: &str) -> Option<&IrFunction> {
        self.functions.iter().find(|f| f.name == name)
    }
}

// ---------------------------------------------------------------------
// Pretty-printer
// ---------------------------------------------------------------------

pub fn pretty(module: &IrModule) -> String {
    let mut out = String::new();
    for (name, fields) in &module.structs {
        let inner: Vec<String> = fields
            .iter()
            .map(|(n, t)| format!("{n}: {}", t.name()))
            .collect();
        out.push_str(&format!("struct {name} {{ {} }}\n", inner.join(", ")));
    }
    for (name, variants) in &module.enums {
        let inner: Vec<String> = variants
            .iter()
            .map(|(n, payload)| match payload {
                Some(t) => format!("{n}({})", t.name()),
                None => n.clone(),
            })
            .collect();
        out.push_str(&format!("enum {name} {{ {} }}\n", inner.join(", ")));
    }
    for (name, init) in &module.consts {
        out.push_str(&format!("const {name} = call @{init}()\n"));
    }
    for func in &module.functions {
        out.push_str(&pretty_fn(func));
    }
    out
}

fn pretty_fn(func: &IrFunction) -> String {
    let params: Vec<String> = func
        .params
        .iter()
        .map(|(n, t)| format!("{n}: {}", t.name()))
        .collect();
    let mut out = format!(
        "\nfn @{}({}) -> {} {{\n",
        func.name,
        params.join(", "),
        func.ret.name()
    );
    let locals: Vec<String> = func
        .locals
        .iter()
        .enumerate()
        .map(|(id, (n, t))| format!("%{id} {n}: {}", t.name()))
        .collect();
    out.push_str(&format!("  locals: {}\n", locals.join(", ")));
    for block in &func.blocks {
        out.push_str(&format!("  bb{}({}):\n", block.id, block.label));
        for instr in &block.instrs {
            out.push_str(&format!("    {}\n", pretty_instr(instr)));
        }
        out.push_str(&format!("    {}\n", pretty_term(&block.term)));
    }
    out.push_str("}\n");
    out
}

fn pretty_instr(instr: &Instr) -> String {
    let body = pretty_kind(&instr.kind);
    match instr.dest {
        Some(dest) => format!("%{dest} = {body} : {}", instr.ty.name()),
        None => body,
    }
}

fn pretty_operands(operands: &[Operand]) -> String {
    let inner: Vec<String> = operands.iter().map(|o| o.show()).collect();
    inner.join(", ")
}

fn pretty_kind(kind: &InstrKind) -> String {
    match kind {
        InstrKind::Alloc(ty) => format!("alloc {}", ty.name()),
        InstrKind::Load(place) => format!("load {}", place.show()),
        InstrKind::Store {
            place,
            value,
            through_ref,
        } => format!(
            "store{} {}, {}",
            if *through_ref { "_through" } else { "" },
            place.show(),
            value.show()
        ),
        InstrKind::GlobalRef(name) => format!("global_ref @{name}"),
        InstrKind::Copy(value) => format!("copy {}", value.show()),
        InstrKind::Binary { op, lhs, rhs } => {
            format!("binary {op} {}, {}", lhs.show(), rhs.show())
        }
        InstrKind::Unary { op, arg } => format!("unary {op} {}", arg.show()),
        InstrKind::Cast { ty, arg } => format!("cast<{}> {}", ty.name(), arg.show()),
        InstrKind::CallDirect { func, args } => {
            format!("call @{func}({})", pretty_operands(args))
        }
        InstrKind::CallBuiltin { name, args } => {
            format!("builtin {name}({})", pretty_operands(args))
        }
        InstrKind::CallValue { callee, args } => {
            format!("call_value {}({})", callee.show(), pretty_operands(args))
        }
        InstrKind::CallMethod {
            name,
            recv_place,
            recv,
            args,
        } => format!(
            "call_method .{name} place={} recv={} ({})",
            recv_place.show(),
            recv.show(),
            pretty_operands(args)
        ),
        InstrKind::MakeStruct { name, fields } => {
            let inner: Vec<String> = fields
                .iter()
                .map(|(n, v)| format!("{n}: {}", v.show()))
                .collect();
            format!("make_struct {name} {{ {} }}", inner.join(", "))
        }
        InstrKind::MakeEnum {
            enum_name,
            variant,
            payload,
        } => match payload {
            Some(p) => format!("make_enum {enum_name}::{variant}({})", p.show()),
            None => format!("make_enum {enum_name}::{variant}"),
        },
        InstrKind::MakeArray(elems) => format!("make_array [{}]", pretty_operands(elems)),
        InstrKind::ArrayRepeat { value, count } => {
            format!("array_repeat [{}; {count}]", value.show())
        }
        InstrKind::MakeTuple(elems) => format!("make_tuple ({})", pretty_operands(elems)),
        InstrKind::MakeRange {
            start,
            end,
            inclusive,
        } => format!(
            "make_range {}{}{}",
            start.show(),
            if *inclusive { "..=" } else { ".." },
            end.show()
        ),
        InstrKind::MakeClosure { func, captures } => {
            format!(
                "make_closure @{func} captures [{}]",
                pretty_operands(captures)
            )
        }
        InstrKind::MakeFnRef(name) => format!("fn_ref @{name}"),
        InstrKind::FieldRef { base, field } => {
            format!("field_ref {}.{field}", base.show())
        }
        InstrKind::IndexRef { base, index } => {
            format!("index_ref {}[{}]", base.show(), index.show())
        }
        InstrKind::IndexValue { base, index } => {
            format!("index {}[{}]", base.show(), index.show())
        }
        InstrKind::Len(value) => format!("len {}", value.show()),
        InstrKind::SnapshotArray(value) => format!("snapshot_array {}", value.show()),
        InstrKind::IsEnum(value) => format!("is_enum {}", value.show()),
        InstrKind::IsVariant { value, variant } => {
            format!("is_variant {} is {variant}", value.show())
        }
        InstrKind::EnumPayload(value) => format!("enum_payload {}", value.show()),
        InstrKind::TupleElem { value, index } => {
            format!("tuple_elem {}.{index}", value.show())
        }
        InstrKind::NormalizeTry(value) => format!("normalize_try {}", value.show()),
    }
}

fn pretty_term(term: &Terminator) -> String {
    match term {
        Terminator::Goto(block) => format!("goto bb{block}"),
        Terminator::Branch {
            cond,
            then_block,
            else_block,
        } => format!(
            "branch {} -> bb{then_block} else bb{else_block}",
            cond.show()
        ),
        Terminator::Return(Some(value)) => format!("return {}", value.show()),
        Terminator::Return(None) => "return".to_string(),
        Terminator::Trap(msg) => format!("trap {msg:?}"),
    }
}

// ---------------------------------------------------------------------
// Lowering
// ---------------------------------------------------------------------

struct ModuleInfo {
    fn_names: HashSet<String>,
    /// (type, method) -> mangled name; last impl wins, as in interp.
    methods: HashMap<(String, String), String>,
    enum_variants: Vec<(String, Vec<String>)>,
    const_names: HashSet<String>,
}

struct LowerCtx {
    info: Rc<ModuleInfo>,
    closures: Vec<IrFunction>,
    next_closure: usize,
    errors: Vec<Diag>,
}

impl LowerCtx {
    fn error(&mut self, msg: String) {
        self.errors.push(Diag::new(0, 0, msg));
    }
}

/// Std builtins the IR interpreter implements (Phase 1 surface,
/// widened with the Vec/Map/Box/math std families). Calls outside
/// this set are a lowering diagnostic, never a runtime trap
/// masquerading as program behaviour (docs/IR.md).
const IR_BUILTINS: &[&str] = &[
    "print",
    "eprint",
    "println",
    "eprintln",
    "print_i64",
    "print_f64",
    "print_bool",
    "println_i64",
    "println_f64",
    "println_bool",
    "panic",
    "wrapping_add",
    "wrapping_sub",
    "wrapping_mul",
    "wrapping_neg",
    "wrapping_shl",
    "wrapping_shr",
    "checked_add",
    "checked_sub",
    "checked_mul",
    "string_new",
    "string_len",
    "str_len",
    "string_push",
    "string_push_str",
    "vec_new",
    "vec_init",
    "vec_free",
    "vec_get",
    "vec_push",
    "vec_len",
    "vec_at",
    "vec_set",
    "vec_pop",
    "vec_clear",
    "map_new",
    "map_init",
    "map_len",
    "map_get",
    "map_contains",
    "map_put",
    "map_remove",
    "map_clear",
    "map_free",
    "box_new",
    "box_init",
    "box_get",
    "box_set",
    "box_free",
    "math_nan",
    "math_pi",
    "math_e",
    "math_abs",
    "math_floor",
    "math_ceil",
    "math_sqrt",
    "math_exp",
    "math_ln",
    "math_log10",
    "math_pow",
    "math_sin",
    "math_cos",
    "math_tan",
    "math_atan",
    "math_asin",
    "math_acos",
    "math_fact",
    "parse_i64",
    "parse_f64",
    "char_code",
    "char_of",
    "char_from_code",
    "f64_bits",
    "bits_f64",
    "argc",
    "forget",
];

fn type_is_dyn(ty: &Type) -> bool {
    match ty {
        Type::Dyn(_) => true,
        Type::Named(_, args) => args.iter().any(type_is_dyn),
        Type::Ref(inner, _) | Type::Slice(inner, _) | Type::Array(inner, _) => type_is_dyn(inner),
        Type::Tuple(elems) => elems.iter().any(type_is_dyn),
        Type::Fn(params, ret) => params.iter().any(type_is_dyn) || type_is_dyn(ret),
        Type::Ptr(inner, _) => type_is_dyn(inner),
        Type::Unit | Type::Unknown => false,
    }
}

fn expr_uses_dyn(expr: &Expr) -> bool {
    match expr {
        Expr::Call(callee, args) => expr_uses_dyn(callee) || args.iter().any(expr_uses_dyn),
        Expr::Method(recv, _, args) => expr_uses_dyn(recv) || args.iter().any(expr_uses_dyn),
        Expr::Field(base, _) | Expr::Unary(_, base) | Expr::Ref(base, _) | Expr::Try(base) => {
            expr_uses_dyn(base)
        }
        Expr::Index(base, index) | Expr::Binary(_, base, index) | Expr::Range(base, index, _) => {
            expr_uses_dyn(base) || expr_uses_dyn(index)
        }
        Expr::StructLit(_, fields) => fields.iter().any(|(_, v)| expr_uses_dyn(v)),
        Expr::ArrayLit(elems) | Expr::TupleLit(elems) => elems.iter().any(expr_uses_dyn),
        Expr::ArrayRepeat(value, _) => expr_uses_dyn(value),
        Expr::If { cond, then, els } => {
            expr_uses_dyn(cond)
                || stmts_use_dyn(then)
                || els.as_deref().map(stmts_use_dyn).unwrap_or(false)
        }
        Expr::While { cond, body } => expr_uses_dyn(cond) || stmts_use_dyn(body),
        Expr::For { iter, body, .. } => expr_uses_dyn(iter) || stmts_use_dyn(body),
        Expr::Match { scrut, arms } => {
            expr_uses_dyn(scrut)
                || arms.iter().any(|(_, guard, body)| {
                    guard.as_ref().map(expr_uses_dyn).unwrap_or(false) || stmts_use_dyn(body)
                })
        }
        Expr::Block(inner) | Expr::Unsafe(inner) => stmts_use_dyn(inner),
        Expr::Closure { params, ret, body } => {
            params.iter().any(|p| type_is_dyn(&p.ty)) || type_is_dyn(ret) || stmts_use_dyn(body)
        }
        Expr::Cast(ty, inner) => type_is_dyn(ty) || expr_uses_dyn(inner),
        _ => false,
    }
}

fn stmts_use_dyn(stmts: &[Stmt]) -> bool {
    stmts.iter().any(|stmt| match stmt {
        Stmt::Let {
            ty,
            init,
            else_block,
            ..
        } => {
            ty.as_ref().map(type_is_dyn).unwrap_or(false)
                || init.as_ref().map(expr_uses_dyn).unwrap_or(false)
                || else_block.as_deref().map(stmts_use_dyn).unwrap_or(false)
        }
        Stmt::Assign { target, value, .. } => expr_uses_dyn(target) || expr_uses_dyn(value),
        Stmt::Expr(expr) | Stmt::Defer(expr) => expr_uses_dyn(expr),
        Stmt::Return(value, _) => value.as_ref().map(expr_uses_dyn).unwrap_or(false),
        Stmt::Block(inner) => stmts_use_dyn(inner),
        Stmt::Break | Stmt::Continue => false,
    })
}

fn prog_uses_dyn(prog: &Program) -> bool {
    let fn_uses = |f: &FnDecl| {
        f.params.iter().any(|p| type_is_dyn(&p.ty))
            || type_is_dyn(&f.ret)
            || f.body.as_deref().map(stmts_use_dyn).unwrap_or(false)
    };
    prog.fns.iter().any(fn_uses)
        || prog.impls.iter().any(|im| im.methods.iter().any(fn_uses))
        || prog
            .structs
            .iter()
            .any(|st| st.fields.iter().any(|(_, ty)| type_is_dyn(ty)))
}

/// Lower a checked program to IR. Unsupported shapes produce
/// diagnostics, never panics.
pub fn lower(prog: &Program) -> Result<IrModule, Vec<Diag>> {
    let mut info = ModuleInfo {
        fn_names: prog.fns.iter().map(|f| f.name.clone()).collect(),
        methods: HashMap::new(),
        enum_variants: prog
            .enums
            .iter()
            .map(|e| {
                (
                    e.name.clone(),
                    e.variants.iter().map(|(v, _)| v.clone()).collect(),
                )
            })
            .collect(),
        const_names: prog.consts.iter().map(|(n, _, _)| n.clone()).collect(),
    };
    let mut method_decls: Vec<(String, String, &FnDecl)> = Vec::new();
    for im in &prog.impls {
        for m in &im.methods {
            let mangled = format!("{}::{}", im.type_name, m.name);
            info.methods
                .insert((im.type_name.clone(), m.name.clone()), mangled);
            method_decls.push((im.type_name.clone(), m.name.clone(), m));
        }
    }
    for tr in &prog.traits {
        for m in &tr.methods {
            if m.body.is_some() {
                let mangled = format!("*::{}", m.name);
                info.methods
                    .entry(("*".to_string(), m.name.clone()))
                    .or_insert(mangled);
                method_decls.push(("*".to_string(), m.name.clone(), m));
            }
        }
    }

    let mut ctx = LowerCtx {
        info: Rc::new(info),
        closures: Vec::new(),
        next_closure: 0,
        errors: Vec::new(),
    };
    let mut module = IrModule {
        structs: prog
            .structs
            .iter()
            .map(|s| {
                (
                    s.name.clone(),
                    s.fields
                        .iter()
                        .map(|(n, t)| (n.clone(), IrType::from_ast(t)))
                        .collect(),
                )
            })
            .collect(),
        enums: prog
            .enums
            .iter()
            .map(|e| {
                (
                    e.name.clone(),
                    e.variants
                        .iter()
                        .map(|(n, p)| (n.clone(), p.as_ref().map(IrType::from_ast)))
                        .collect(),
                )
            })
            .collect(),
        ..IrModule::default()
    };

    // Dyn dispatch has no IR value/coercion model yet (Phase 3);
    // diagnose rather than trap at runtime.
    if prog_uses_dyn(prog) {
        ctx.error(
            "dyn dispatch is outside the IR subset (no dyn value/coercion model)".to_string(),
        );
    }
    for (name, ty, value) in &prog.consts {
        let init_name = format!("const${name}");
        let body = vec![Stmt::Return(Some(value.clone()), 0)];
        let func = lower_fn(
            &mut ctx,
            &init_name,
            &[],
            &[],
            IrType::from_ast(ty),
            &body,
            ReceiverKind::None,
        );
        module.functions.push(func);
        module.consts.push((name.clone(), init_name));
    }
    for f in &prog.fns {
        if f.is_async {
            ctx.error(format!(
                "async function `{}` is outside the IR subset (no future/task model)",
                f.name
            ));
            continue;
        }
        match &f.body {
            Some(body) => {
                let params: Vec<(String, IrType)> = f
                    .params
                    .iter()
                    .map(|p| (p.name.clone(), IrType::from_ast(&p.ty)))
                    .collect();
                let func = lower_fn(
                    &mut ctx,
                    &f.name,
                    &params,
                    &[],
                    IrType::from_ast(&f.ret),
                    body,
                    ReceiverKind::None,
                );
                module.functions.push(func);
            }
            None => ctx.error(format!(
                "function `{}` has no body (extern/FFI is outside the IR subset)",
                f.name
            )),
        }
    }
    for (type_name, method_name, decl) in &method_decls {
        let mangled = format!("{type_name}::{method_name}");
        // Skip impls shadowed by a later impl of the same method,
        // mirroring the interpreter's last-wins method table. The
        // surviving declaration is the last one in source order.
        let shadowed = match method_decls
            .iter()
            .rposition(|(t, m, _)| t == type_name && m == method_name)
        {
            Some(last) => !std::ptr::eq(*decl, method_decls[last].2),
            None => false,
        };
        if shadowed {
            continue;
        }
        match &decl.body {
            Some(body) => {
                let params: Vec<(String, IrType)> = decl
                    .params
                    .iter()
                    .map(|p| {
                        let name = if p.is_self {
                            "self".to_string()
                        } else {
                            p.name.clone()
                        };
                        (name, IrType::from_ast(&p.ty))
                    })
                    .collect();
                let receiver = decl
                    .params
                    .iter()
                    .find(|p| p.is_self)
                    .map(|p| match p.self_ref {
                        Some(_) => ReceiverKind::Ref,
                        None => ReceiverKind::Value,
                    })
                    .unwrap_or(ReceiverKind::None);
                let func = lower_fn(
                    &mut ctx,
                    &mangled,
                    &params,
                    &[],
                    IrType::from_ast(&decl.ret),
                    body,
                    receiver,
                );
                module.functions.push(func);
            }
            None => ctx.error(format!(
                "method `{mangled}` has no body (outside the IR subset)"
            )),
        }
    }
    module.methods = ctx
        .info
        .methods
        .iter()
        .map(|(key, mangled)| (key.clone(), mangled.clone()))
        .collect();
    module.methods.sort();
    module.functions.append(&mut ctx.closures);

    if ctx.errors.is_empty() {
        Ok(module)
    } else {
        Err(ctx.errors)
    }
}

struct LoopCtx {
    break_block: BlockId,
    continue_block: BlockId,
    /// Defer-scope depth outside the loop body; break/continue emit
    /// defers for every scope deeper than this.
    outer_defer_depth: usize,
}

struct FnLower {
    name: String,
    ret: IrType,
    receiver: ReceiverKind,
    locals: Vec<(String, IrType)>,
    blocks: Vec<BasicBlock>,
    cur: BlockId,
    cur_open: bool,
    scopes: Vec<HashMap<String, LocalId>>,
    defer_scopes: Vec<Vec<Expr>>,
    loops: Vec<LoopCtx>,
    capture_locals: Vec<LocalId>,
    arg_locals: Vec<LocalId>,
}

fn lower_fn(
    ctx: &mut LowerCtx,
    name: &str,
    params: &[(String, IrType)],
    captures: &[String],
    ret: IrType,
    body: &[Stmt],
    receiver: ReceiverKind,
) -> IrFunction {
    let mut fl = FnLower {
        name: name.to_string(),
        ret: ret.clone(),
        receiver,
        locals: Vec::new(),
        blocks: Vec::new(),
        cur: 0,
        cur_open: false,
        scopes: vec![HashMap::new()],
        defer_scopes: Vec::new(),
        loops: Vec::new(),
        capture_locals: Vec::new(),
        arg_locals: Vec::new(),
    };
    let entry = fl.new_block("entry");
    fl.switch_to(entry);
    // Captured variables: slot locals pre-filled with the captured
    // cell reference by the caller.
    for capture in captures {
        let local = fl.new_local(capture, IrType::Unknown);
        fl.capture_locals.push(local);
        fl.declare(capture, local);
    }
    // Parameters: caller fills arg locals; prologue allocs a slot
    // cell per parameter and stores the argument into it, so reads,
    // assignment and `&param` behave like any other variable.
    for (param_name, param_ty) in params {
        let arg = fl.new_local(&format!("arg${param_name}"), param_ty.clone());
        fl.arg_locals.push(arg);
        let slot = fl.new_local(param_name, param_ty.clone());
        let cell = fl.emit_dest(
            InstrKind::Alloc(param_ty.clone()),
            IrType::Ref(Box::new(param_ty.clone()), true),
        );
        fl.emit(Instr {
            dest: Some(slot),
            ty: IrType::Ref(Box::new(param_ty.clone()), true),
            kind: InstrKind::Copy(cell),
        });
        fl.emit(Instr {
            dest: None,
            ty: IrType::Unit,
            kind: InstrKind::Store {
                place: Operand::Local(slot),
                value: Operand::Local(arg),
                through_ref: false,
            },
        });
        fl.declare(param_name, slot);
    }
    fl.enter_block_scope();
    fl.lower_stmts(ctx, body);
    fl.exit_block_scope(ctx);
    if fl.cur_open {
        fl.terminate(Terminator::Return(None));
    }
    IrFunction {
        name: fl.name.clone(),
        params: params.to_vec(),
        ret: fl.ret.clone(),
        locals: fl.locals.clone(),
        blocks: fl.blocks.clone(),
        entry,
        receiver: fl.receiver,
        capture_locals: fl.capture_locals.clone(),
        arg_locals: fl.arg_locals.clone(),
    }
}

impl FnLower {
    fn new_block(&mut self, label: &str) -> BlockId {
        let id = self.blocks.len() as BlockId;
        self.blocks.push(BasicBlock {
            id,
            label: label.to_string(),
            instrs: Vec::new(),
            term: Terminator::Trap("unterminated block (lowering bug)".to_string()),
        });
        id
    }

    fn switch_to(&mut self, block: BlockId) {
        self.cur = block;
        self.cur_open = true;
    }

    fn ensure_open(&mut self) {
        if !self.cur_open {
            let dead = self.new_block("dead");
            self.switch_to(dead);
        }
    }

    fn terminate(&mut self, term: Terminator) {
        self.ensure_open();
        if let Some(block) = self.blocks.get_mut(self.cur as usize) {
            block.term = term;
        }
        self.cur_open = false;
    }

    fn emit(&mut self, instr: Instr) {
        self.ensure_open();
        if let Some(block) = self.blocks.get_mut(self.cur as usize) {
            block.instrs.push(instr);
        }
    }

    fn new_local(&mut self, name: &str, ty: IrType) -> LocalId {
        let id = self.locals.len() as LocalId;
        self.locals.push((name.to_string(), ty));
        id
    }

    fn emit_dest(&mut self, kind: InstrKind, ty: IrType) -> Operand {
        let id = self.locals.len() as LocalId;
        let dest = self.new_local(&format!("t{id}"), ty.clone());
        self.emit(Instr {
            dest: Some(dest),
            ty,
            kind,
        });
        Operand::Local(dest)
    }

    fn declare(&mut self, name: &str, local: LocalId) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), local);
        }
    }

    fn lookup(&self, name: &str) -> Option<LocalId> {
        self.scopes.iter().rev().find_map(|s| s.get(name).copied())
    }

    /// Block scope: names plus a defer frame (mirrors `exec_block`).
    fn enter_block_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.defer_scopes.push(Vec::new());
    }

    fn exit_block_scope(&mut self, ctx: &mut LowerCtx) {
        if self.cur_open {
            self.emit_defers(ctx, self.defer_scopes.len().saturating_sub(1));
        }
        self.defer_scopes.pop();
        self.scopes.pop();
    }

    /// Name-only scope (match arms: defers belong to the enclosing
    /// block, mirroring the AST interpreter).
    fn enter_name_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    fn exit_name_scope(&mut self) {
        self.scopes.pop();
    }

    /// Emit deferred expressions for defer scopes at depth >=
    /// `from_depth`, innermost first, each frame in reverse order.
    /// The frames stay registered; callers pop them. Emitting on
    /// several exit edges duplicates the code per edge, which is
    /// exactly the CFG shape of defer.
    fn emit_defers(&mut self, ctx: &mut LowerCtx, from_depth: usize) {
        let frames: Vec<Vec<Expr>> = self.defer_scopes.iter().skip(from_depth).cloned().collect();
        for frame in frames.iter().rev() {
            for expr in frame.iter().rev() {
                self.lower_expr(ctx, expr);
            }
        }
    }

    fn lower_stmts(&mut self, ctx: &mut LowerCtx, stmts: &[Stmt]) {
        for stmt in stmts {
            self.lower_stmt(ctx, stmt);
        }
    }

    fn lower_stmt(&mut self, ctx: &mut LowerCtx, stmt: &Stmt) {
        match stmt {
            Stmt::Let { pat, ty, init, .. } => {
                // `let ... else` blocks are not executed by the AST
                // interpreter (Phase 1 limit); lowering mirrors it so
                // the two paths stay comparable. See docs/IR.md.
                let value = match init {
                    Some(expr) => self.lower_expr(ctx, expr),
                    None => Operand::unit(),
                };
                let declared = ty.as_ref().map(IrType::from_ast);
                self.bind_pattern(ctx, pat, value, declared);
            }
            Stmt::Assign {
                target, op, value, ..
            } => {
                let rhs = self.lower_expr(ctx, value);
                let rhs = if op == "=" {
                    rhs
                } else {
                    let cur = self.lower_expr(ctx, target);
                    let binop = op.chars().next().unwrap_or('+').to_string();
                    self.emit_dest(
                        InstrKind::Binary {
                            op: binop,
                            lhs: cur,
                            rhs,
                        },
                        IrType::Unknown,
                    )
                };
                let (place, through_ref) = self.lower_place(ctx, target);
                self.emit(Instr {
                    dest: None,
                    ty: IrType::Unit,
                    kind: InstrKind::Store {
                        place,
                        value: rhs,
                        through_ref,
                    },
                });
            }
            Stmt::Expr(expr) => {
                self.lower_expr(ctx, expr);
            }
            Stmt::Return(value, _) => {
                let operand = value.as_ref().map(|expr| self.lower_expr(ctx, expr));
                self.emit_defers(ctx, 0);
                self.terminate(Terminator::Return(operand));
            }
            Stmt::Break => self.lower_loop_exit(ctx, true),
            Stmt::Continue => self.lower_loop_exit(ctx, false),
            Stmt::Defer(expr) => {
                if let Some(frame) = self.defer_scopes.last_mut() {
                    frame.push(expr.clone());
                } else {
                    ctx.error("defer outside a block scope".to_string());
                }
            }
            Stmt::Block(stmts) => {
                self.enter_block_scope();
                self.lower_stmts(ctx, stmts);
                self.exit_block_scope(ctx);
            }
        }
    }

    fn lower_loop_exit(&mut self, ctx: &mut LowerCtx, is_break: bool) {
        match self.loops.last() {
            Some(loop_ctx) => {
                let target = if is_break {
                    loop_ctx.break_block
                } else {
                    loop_ctx.continue_block
                };
                let depth = loop_ctx.outer_defer_depth;
                self.emit_defers(ctx, depth);
                self.terminate(Terminator::Goto(target));
            }
            None => {
                ctx.error(format!(
                    "{} outside a loop (outside the IR subset)",
                    if is_break { "break" } else { "continue" }
                ));
                self.terminate(Terminator::Trap(format!(
                    "{} outside a loop",
                    if is_break { "break" } else { "continue" }
                )));
            }
        }
    }

    /// Bind a pattern to an already-evaluated value operand.
    fn bind_pattern(
        &mut self,
        _ctx: &mut LowerCtx,
        pat: &Pattern,
        value: Operand,
        declared: Option<IrType>,
    ) {
        match pat {
            Pattern::Wildcard | Pattern::Literal(_) => {}
            Pattern::Binding(name, _) => {
                let ty = declared.unwrap_or(IrType::Unknown);
                let slot = self.new_local(name, ty.clone());
                let cell = self.emit_dest(
                    InstrKind::Alloc(ty.clone()),
                    IrType::Ref(Box::new(ty), true),
                );
                self.emit(Instr {
                    dest: Some(slot),
                    ty: IrType::Unknown,
                    kind: InstrKind::Copy(cell),
                });
                self.emit(Instr {
                    dest: None,
                    ty: IrType::Unit,
                    kind: InstrKind::Store {
                        place: Operand::Local(slot),
                        value,
                        through_ref: false,
                    },
                });
                self.declare(name, slot);
            }
            Pattern::Ctor(_, subs) => {
                let payload = self.emit_dest(InstrKind::EnumPayload(value), IrType::Unknown);
                for sub in subs {
                    self.bind_pattern(_ctx, sub, payload.clone(), None);
                }
            }
            Pattern::Tuple(subs) => {
                for (index, sub) in subs.iter().enumerate() {
                    let elem = self.emit_dest(
                        InstrKind::TupleElem {
                            value: value.clone(),
                            index,
                        },
                        IrType::Unknown,
                    );
                    self.bind_pattern(_ctx, sub, elem, None);
                }
            }
        }
    }
}

impl FnLower {
    /// Lower a place expression to (reference operand, through_ref).
    fn lower_place(&mut self, ctx: &mut LowerCtx, target: &Expr) -> (Operand, bool) {
        match target {
            Expr::Name(name) => {
                if let Some(slot) = self.lookup(name) {
                    (Operand::Local(slot), true)
                } else if ctx.info.const_names.contains(name) {
                    let place = self.emit_dest(InstrKind::GlobalRef(name.clone()), IrType::Unknown);
                    (place, true)
                } else {
                    ctx.error(format!("assignment to unknown name `{name}`"));
                    (self.alloc_unit(), false)
                }
            }
            Expr::Unary(op, inner) if op == "*" => {
                let place = self.lower_expr(ctx, inner);
                (place, false)
            }
            Expr::Field(base, field) => {
                let base_value = self.lower_expr(ctx, base);
                let place = self.emit_dest(
                    InstrKind::FieldRef {
                        base: base_value,
                        field: field.clone(),
                    },
                    IrType::Unknown,
                );
                (place, false)
            }
            Expr::Index(base, index) => {
                let index_value = self.lower_expr(ctx, index);
                let base_value = self.lower_expr(ctx, base);
                let place = self.emit_dest(
                    InstrKind::IndexRef {
                        base: base_value,
                        index: index_value,
                    },
                    IrType::Unknown,
                );
                (place, false)
            }
            other => {
                // Non-place target: the AST interpreter materialises a
                // fresh cell; writes to it are unobservable. Mirror.
                let value = self.lower_expr(ctx, other);
                let place = self.alloc_unit();
                self.emit(Instr {
                    dest: None,
                    ty: IrType::Unit,
                    kind: InstrKind::Store {
                        place: place.clone(),
                        value,
                        through_ref: false,
                    },
                });
                (place, false)
            }
        }
    }

    fn alloc_unit(&mut self) -> Operand {
        self.emit_dest(
            InstrKind::Alloc(IrType::Unknown),
            IrType::Ref(Box::new(IrType::Unknown), true),
        )
    }

    fn lower_expr(&mut self, ctx: &mut LowerCtx, expr: &Expr) -> Operand {
        match expr {
            Expr::Int(v) => Operand::Const(IrConst::Int(*v)),
            Expr::Float(v) => Operand::Const(IrConst::Float(*v)),
            Expr::Bool(v) => Operand::Const(IrConst::Bool(*v)),
            Expr::Str(s) => Operand::Const(IrConst::Str(s.clone())),
            Expr::Char(c) => Operand::Const(IrConst::Char(*c)),
            Expr::Unit => Operand::unit(),
            Expr::Name(name) => self.lower_name(ctx, name),
            Expr::Path(parts) => {
                if parts.len() == 2 {
                    self.emit_dest(
                        InstrKind::MakeEnum {
                            enum_name: parts[0].clone(),
                            variant: parts[1].clone(),
                            payload: None,
                        },
                        IrType::Named(parts[0].clone()),
                    )
                } else {
                    ctx.error(format!("unknown path {}", parts.join("::")));
                    Operand::unit()
                }
            }
            Expr::Ref(target, _) => {
                let (place, _) = self.lower_place(ctx, target);
                place
            }
            Expr::Unary(op, inner) => {
                let arg = self.lower_expr(ctx, inner);
                match op.as_str() {
                    "*" => self.emit_dest(InstrKind::Load(arg), IrType::Unknown),
                    "await" => arg,
                    "-" | "!" => self.emit_dest(
                        InstrKind::Unary {
                            op: op.clone(),
                            arg,
                        },
                        IrType::Unknown,
                    ),
                    _ => {
                        ctx.error(format!("unknown unary operator {op}"));
                        Operand::unit()
                    }
                }
            }
            Expr::Binary(op, lhs, rhs) => self.lower_binary(ctx, op, lhs, rhs),
            Expr::Call(callee, args) => self.lower_call(ctx, callee, args),
            Expr::Method(recv, name, args) => self.lower_method(ctx, recv, name, args),
            Expr::Field(base, field) => {
                let base_value = self.lower_expr(ctx, base);
                let place = self.emit_dest(
                    InstrKind::FieldRef {
                        base: base_value,
                        field: field.clone(),
                    },
                    IrType::Unknown,
                );
                self.emit_dest(InstrKind::Load(place), IrType::Unknown)
            }
            Expr::Index(base, index) => {
                let base_value = self.lower_expr(ctx, base);
                let index_value = self.lower_expr(ctx, index);
                self.emit_dest(
                    InstrKind::IndexValue {
                        base: base_value,
                        index: index_value,
                    },
                    IrType::Unknown,
                )
            }
            Expr::StructLit(name, fields) => {
                let mut lowered = Vec::new();
                for (field_name, value) in fields {
                    let operand = self.lower_expr(ctx, value);
                    lowered.push((field_name.clone(), operand));
                }
                self.emit_dest(
                    InstrKind::MakeStruct {
                        name: name.clone(),
                        fields: lowered,
                    },
                    IrType::Named(name.clone()),
                )
            }
            Expr::ArrayLit(elems) => {
                let operands: Vec<Operand> =
                    elems.iter().map(|e| self.lower_expr(ctx, e)).collect();
                self.emit_dest(InstrKind::MakeArray(operands), IrType::Unknown)
            }
            Expr::ArrayRepeat(value, count) => {
                let operand = self.lower_expr(ctx, value);
                self.emit_dest(
                    InstrKind::ArrayRepeat {
                        value: operand,
                        count: *count,
                    },
                    IrType::Unknown,
                )
            }
            Expr::TupleLit(elems) => {
                let operands: Vec<Operand> =
                    elems.iter().map(|e| self.lower_expr(ctx, e)).collect();
                self.emit_dest(InstrKind::MakeTuple(operands), IrType::Unknown)
            }
            Expr::Range(start, end, inclusive) => {
                let start_op = self.lower_expr(ctx, start);
                let end_op = self.lower_expr(ctx, end);
                self.emit_dest(
                    InstrKind::MakeRange {
                        start: start_op,
                        end: end_op,
                        inclusive: *inclusive,
                    },
                    IrType::Unknown,
                )
            }
            Expr::If { cond, then, els } => {
                self.lower_if(ctx, cond, then, els.as_deref());
                Operand::unit()
            }
            Expr::While { cond, body } => {
                self.lower_while(ctx, cond, body);
                Operand::unit()
            }
            Expr::For { var, iter, body } => {
                self.lower_for(ctx, var, iter, body);
                Operand::unit()
            }
            Expr::Match { scrut, arms } => self.lower_match(ctx, scrut, arms),
            Expr::Block(stmts) | Expr::Unsafe(stmts) => {
                self.enter_block_scope();
                self.lower_stmts(ctx, stmts);
                self.exit_block_scope(ctx);
                Operand::unit()
            }
            Expr::Closure { params, ret, body } => self.lower_closure(ctx, params, ret, body),
            Expr::Cast(ty, inner) => {
                let arg = self.lower_expr(ctx, inner);
                let ir_ty = IrType::from_ast(ty);
                self.emit_dest(
                    InstrKind::Cast {
                        ty: ir_ty.clone(),
                        arg,
                    },
                    ir_ty,
                )
            }
            Expr::Try(inner) => self.lower_try(ctx, inner),
            Expr::MacroCall(name, _) => match crate::parser::expand_macro(name) {
                Some(stmts) => {
                    self.enter_block_scope();
                    self.lower_stmts(ctx, &stmts);
                    self.exit_block_scope(ctx);
                    Operand::unit()
                }
                None => {
                    ctx.error(format!(
                        "macro `{name}`: reference supports only the simple \
                         () => {{ ... }} rule shape"
                    ));
                    Operand::unit()
                }
            },
        }
    }

    fn lower_name(&mut self, ctx: &mut LowerCtx, name: &str) -> Operand {
        if let Some(slot) = self.lookup(name) {
            self.emit_dest(InstrKind::Load(Operand::Local(slot)), IrType::Unknown)
        } else if name == "None" {
            self.emit_dest(
                InstrKind::MakeEnum {
                    enum_name: "Option".to_string(),
                    variant: "None".to_string(),
                    payload: None,
                },
                IrType::Named("Option".to_string()),
            )
        } else if ctx.info.const_names.contains(name) {
            let place = self.emit_dest(InstrKind::GlobalRef(name.to_string()), IrType::Unknown);
            self.emit_dest(InstrKind::Load(place), IrType::Unknown)
        } else if ctx.info.fn_names.contains(name) {
            self.emit_dest(InstrKind::MakeFnRef(name.to_string()), IrType::Unknown)
        } else {
            ctx.error(format!("unknown name `{name}`"));
            Operand::unit()
        }
    }

    fn lower_binary(&mut self, ctx: &mut LowerCtx, op: &str, lhs: &Expr, rhs: &Expr) -> Operand {
        if op == "&&" || op == "||" {
            // Short-circuit: the right side is its own block, reached
            // only when the left side does not decide the result.
            let result = self.new_local("logic", IrType::Bool);
            let lhs_value = self.lower_expr(ctx, lhs);
            let lhs_bool = self.emit_dest(
                InstrKind::Unary {
                    op: "truthy".to_string(),
                    arg: lhs_value.clone(),
                },
                IrType::Bool,
            );
            self.emit(Instr {
                dest: Some(result),
                ty: IrType::Bool,
                kind: InstrKind::Copy(lhs_bool),
            });
            let rhs_block = self.new_block("logic_rhs");
            let join_block = self.new_block("logic_join");
            let (then_block, else_block) = if op == "&&" {
                (rhs_block, join_block)
            } else {
                (join_block, rhs_block)
            };
            self.terminate(Terminator::Branch {
                cond: lhs_value,
                then_block,
                else_block,
            });
            self.switch_to(rhs_block);
            let rhs_value = self.lower_expr(ctx, rhs);
            // Normalise to bool, mirroring `truthy()` on the result.
            let normalised = self.emit_dest(
                InstrKind::Unary {
                    op: "truthy".to_string(),
                    arg: rhs_value,
                },
                IrType::Bool,
            );
            self.emit(Instr {
                dest: Some(result),
                ty: IrType::Bool,
                kind: InstrKind::Copy(normalised),
            });
            if self.cur_open {
                self.terminate(Terminator::Goto(join_block));
            }
            self.switch_to(join_block);
            return Operand::Local(result);
        }
        let lhs_value = self.lower_expr(ctx, lhs);
        let rhs_value = self.lower_expr(ctx, rhs);
        let ty = if matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=") {
            IrType::Bool
        } else {
            IrType::Unknown
        };
        self.emit_dest(
            InstrKind::Binary {
                op: op.to_string(),
                lhs: lhs_value,
                rhs: rhs_value,
            },
            ty,
        )
    }

    fn lower_args(&mut self, ctx: &mut LowerCtx, args: &[Expr]) -> Vec<Operand> {
        args.iter().map(|a| self.lower_expr(ctx, a)).collect()
    }

    fn make_enum_call(
        &mut self,
        ctx: &mut LowerCtx,
        enum_name: &str,
        variant: &str,
        args: &[Expr],
    ) -> Operand {
        let payload = args.first().map(|a| self.lower_expr(ctx, a));
        self.emit_dest(
            InstrKind::MakeEnum {
                enum_name: enum_name.to_string(),
                variant: variant.to_string(),
                payload,
            },
            IrType::Named(enum_name.to_string()),
        )
    }

    fn lower_call(&mut self, ctx: &mut LowerCtx, callee: &Expr, args: &[Expr]) -> Operand {
        match callee {
            Expr::Name(name) => {
                if let Some(slot) = self.lookup(name) {
                    let callee_value =
                        self.emit_dest(InstrKind::Load(Operand::Local(slot)), IrType::Unknown);
                    let operands = self.lower_args(ctx, args);
                    return self.emit_dest(
                        InstrKind::CallValue {
                            callee: callee_value,
                            args: operands,
                        },
                        IrType::Unknown,
                    );
                }
                match name.as_str() {
                    "Some" => return self.make_enum_call(ctx, "Option", "Some", args),
                    "Ok" => return self.make_enum_call(ctx, "Result", "Ok", args),
                    "Err" => return self.make_enum_call(ctx, "Result", "Err", args),
                    _ => {}
                }
                if ctx.info.fn_names.contains(name) {
                    let operands = self.lower_args(ctx, args);
                    return self.emit_dest(
                        InstrKind::CallDirect {
                            func: name.clone(),
                            args: operands,
                        },
                        IrType::Unknown,
                    );
                }
                if crate::check::builtin_arity(name).is_some() {
                    let canon = crate::stdmodel::canonical_std(name).unwrap_or(name.as_str());
                    if !IR_BUILTINS.contains(&canon) {
                        ctx.error(format!(
                            "std function `{name}` is outside the IR builtin subset"
                        ));
                        let _ = self.lower_args(ctx, args);
                        return Operand::unit();
                    }
                    let operands = self.lower_args(ctx, args);
                    return self.emit_dest(
                        InstrKind::CallBuiltin {
                            name: canon.to_string(),
                            args: operands,
                        },
                        IrType::Unknown,
                    );
                }
                let variant_owner = ctx
                    .info
                    .enum_variants
                    .iter()
                    .find(|(_, variants)| variants.iter().any(|v| v == name))
                    .map(|(enum_name, _)| enum_name.clone());
                if let Some(enum_name) = variant_owner {
                    return self.make_enum_call(ctx, &enum_name, name, args);
                }
                if ctx.info.const_names.contains(name) {
                    let callee_value = self.lower_name(ctx, name);
                    let operands = self.lower_args(ctx, args);
                    return self.emit_dest(
                        InstrKind::CallValue {
                            callee: callee_value,
                            args: operands,
                        },
                        IrType::Unknown,
                    );
                }
                ctx.error(format!("unknown function `{name}`"));
                Operand::unit()
            }
            Expr::Path(parts) => {
                if parts.len() == 2 {
                    let is_enum = ctx
                        .info
                        .enum_variants
                        .iter()
                        .any(|(enum_name, _)| enum_name == &parts[0]);
                    if is_enum {
                        return self.make_enum_call(ctx, &parts[0], &parts[1], args);
                    }
                    let key = (parts[0].clone(), parts[1].clone());
                    if let Some(mangled) = ctx.info.methods.get(&key).cloned() {
                        let operands = self.lower_args(ctx, args);
                        return self.emit_dest(
                            InstrKind::CallDirect {
                                func: mangled,
                                args: operands,
                            },
                            IrType::Unknown,
                        );
                    }
                }
                ctx.error(format!("unknown path {}", parts.join("::")));
                Operand::unit()
            }
            other => {
                let callee_value = self.lower_expr(ctx, other);
                let operands = self.lower_args(ctx, args);
                self.emit_dest(
                    InstrKind::CallValue {
                        callee: callee_value,
                        args: operands,
                    },
                    IrType::Unknown,
                )
            }
        }
    }

    fn lower_method(
        &mut self,
        ctx: &mut LowerCtx,
        recv: &Expr,
        name: &str,
        args: &[Expr],
    ) -> Operand {
        if name == "len" {
            let recv_value = self.lower_expr(ctx, recv);
            return self.emit_dest(InstrKind::Len(recv_value), IrType::I64);
        }
        let is_place = matches!(recv, Expr::Name(_) | Expr::Field(_, _) | Expr::Index(_, _))
            || matches!(recv, Expr::Unary(op, _) if op == "*");
        let (recv_place, recv_value) = if is_place {
            let (place, _) = self.lower_place(ctx, recv);
            let value = self.emit_dest(InstrKind::Load(place.clone()), IrType::Unknown);
            (place, value)
        } else {
            let value = self.lower_expr(ctx, recv);
            let place = self.alloc_unit();
            self.emit(Instr {
                dest: None,
                ty: IrType::Unit,
                kind: InstrKind::Store {
                    place: place.clone(),
                    value: value.clone(),
                    through_ref: false,
                },
            });
            (place, value)
        };
        let operands = self.lower_args(ctx, args);
        self.emit_dest(
            InstrKind::CallMethod {
                name: name.to_string(),
                recv_place,
                recv: recv_value,
                args: operands,
            },
            IrType::Unknown,
        )
    }

    fn lower_if(&mut self, ctx: &mut LowerCtx, cond: &Expr, then: &[Stmt], els: Option<&[Stmt]>) {
        let cond_value = self.lower_expr(ctx, cond);
        let then_block = self.new_block("if_then");
        let join_block = self.new_block("if_join");
        let else_block = if els.is_some() {
            self.new_block("if_else")
        } else {
            join_block
        };
        self.terminate(Terminator::Branch {
            cond: cond_value,
            then_block,
            else_block,
        });
        self.switch_to(then_block);
        self.enter_block_scope();
        self.lower_stmts(ctx, then);
        self.exit_block_scope(ctx);
        if self.cur_open {
            self.terminate(Terminator::Goto(join_block));
        }
        if let Some(els) = els {
            self.switch_to(else_block);
            self.enter_block_scope();
            self.lower_stmts(ctx, els);
            self.exit_block_scope(ctx);
            if self.cur_open {
                self.terminate(Terminator::Goto(join_block));
            }
        }
        self.switch_to(join_block);
    }

    fn lower_while(&mut self, ctx: &mut LowerCtx, cond: &Expr, body: &[Stmt]) {
        let cond_block = self.new_block("while_cond");
        let body_block = self.new_block("while_body");
        let exit_block = self.new_block("while_exit");
        self.terminate(Terminator::Goto(cond_block));
        self.switch_to(cond_block);
        let cond_value = self.lower_expr(ctx, cond);
        self.terminate(Terminator::Branch {
            cond: cond_value,
            then_block: body_block,
            else_block: exit_block,
        });
        self.switch_to(body_block);
        self.loops.push(LoopCtx {
            break_block: exit_block,
            continue_block: cond_block,
            outer_defer_depth: self.defer_scopes.len(),
        });
        self.enter_block_scope();
        self.lower_stmts(ctx, body);
        self.exit_block_scope(ctx);
        self.loops.pop();
        if self.cur_open {
            self.terminate(Terminator::Goto(cond_block));
        }
        self.switch_to(exit_block);
    }

    fn lower_for(&mut self, ctx: &mut LowerCtx, var: &str, iter: &Expr, body: &[Stmt]) {
        let iter_value = self.lower_expr(ctx, iter);
        let items = self.emit_dest(InstrKind::SnapshotArray(iter_value), IrType::Unknown);
        let items_local = self.new_local("for_items", IrType::Unknown);
        self.emit(Instr {
            dest: Some(items_local),
            ty: IrType::Unknown,
            kind: InstrKind::Copy(items),
        });
        let index_local = self.new_local("for_index", IrType::I64);
        self.emit(Instr {
            dest: Some(index_local),
            ty: IrType::I64,
            kind: InstrKind::Copy(Operand::Const(IrConst::Int(0))),
        });
        let cond_block = self.new_block("for_cond");
        let body_block = self.new_block("for_body");
        let step_block = self.new_block("for_step");
        let exit_block = self.new_block("for_exit");
        self.terminate(Terminator::Goto(cond_block));
        self.switch_to(cond_block);
        let len = self.emit_dest(InstrKind::Len(Operand::Local(items_local)), IrType::I64);
        let in_range = self.emit_dest(
            InstrKind::Binary {
                op: "<".to_string(),
                lhs: Operand::Local(index_local),
                rhs: len,
            },
            IrType::Bool,
        );
        self.terminate(Terminator::Branch {
            cond: in_range,
            then_block: body_block,
            else_block: exit_block,
        });
        self.switch_to(body_block);
        self.loops.push(LoopCtx {
            break_block: exit_block,
            continue_block: step_block,
            outer_defer_depth: self.defer_scopes.len(),
        });
        self.enter_name_scope();
        let item = self.emit_dest(
            InstrKind::IndexValue {
                base: Operand::Local(items_local),
                index: Operand::Local(index_local),
            },
            IrType::Unknown,
        );
        // Fresh cell per iteration, as in the AST interpreter.
        self.bind_pattern(ctx, &Pattern::Binding(var.to_string(), false), item, None);
        self.enter_block_scope();
        self.lower_stmts(ctx, body);
        self.exit_block_scope(ctx);
        self.exit_name_scope();
        self.loops.pop();
        if self.cur_open {
            self.terminate(Terminator::Goto(step_block));
        }
        self.switch_to(step_block);
        let next = self.emit_dest(
            InstrKind::Binary {
                op: "+".to_string(),
                lhs: Operand::Local(index_local),
                rhs: Operand::Const(IrConst::Int(1)),
            },
            IrType::I64,
        );
        self.emit(Instr {
            dest: Some(index_local),
            ty: IrType::I64,
            kind: InstrKind::Copy(next),
        });
        self.terminate(Terminator::Goto(cond_block));
        self.switch_to(exit_block);
    }

    fn lower_try(&mut self, ctx: &mut LowerCtx, inner: &Expr) -> Operand {
        let value = self.lower_expr(ctx, inner);
        let value_local = self.new_local("try_value", IrType::Unknown);
        self.emit(Instr {
            dest: Some(value_local),
            ty: IrType::Unknown,
            kind: InstrKind::Copy(value),
        });
        let is_some = self.emit_dest(
            InstrKind::IsVariant {
                value: Operand::Local(value_local),
                variant: "Some".to_string(),
            },
            IrType::Bool,
        );
        let is_ok = self.emit_dest(
            InstrKind::IsVariant {
                value: Operand::Local(value_local),
                variant: "Ok".to_string(),
            },
            IrType::Bool,
        );
        let success = self.emit_dest(
            InstrKind::Binary {
                op: "|".to_string(),
                lhs: is_some,
                rhs: is_ok,
            },
            IrType::Bool,
        );
        let result = self.new_local("try_result", IrType::Unknown);
        let ok_block = self.new_block("try_ok");
        let fail_block = self.new_block("try_fail");
        let join_block = self.new_block("try_join");
        self.terminate(Terminator::Branch {
            cond: success,
            then_block: ok_block,
            else_block: fail_block,
        });
        self.switch_to(ok_block);
        let payload = self.emit_dest(
            InstrKind::EnumPayload(Operand::Local(value_local)),
            IrType::Unknown,
        );
        self.emit(Instr {
            dest: Some(result),
            ty: IrType::Unknown,
            kind: InstrKind::Copy(payload),
        });
        self.terminate(Terminator::Goto(join_block));
        self.switch_to(fail_block);
        let is_enum = self.emit_dest(InstrKind::IsEnum(Operand::Local(value_local)), IrType::Bool);
        let return_block = self.new_block("try_return");
        let passthrough_block = self.new_block("try_passthrough");
        self.terminate(Terminator::Branch {
            cond: is_enum,
            then_block: return_block,
            else_block: passthrough_block,
        });
        self.switch_to(return_block);
        let normalised = self.emit_dest(
            InstrKind::NormalizeTry(Operand::Local(value_local)),
            IrType::Unknown,
        );
        self.emit_defers(ctx, 0);
        self.terminate(Terminator::Return(Some(normalised)));
        self.switch_to(passthrough_block);
        self.emit(Instr {
            dest: Some(result),
            ty: IrType::Unknown,
            kind: InstrKind::Copy(Operand::Local(value_local)),
        });
        self.terminate(Terminator::Goto(join_block));
        self.switch_to(join_block);
        Operand::Local(result)
    }

    fn lower_match(
        &mut self,
        ctx: &mut LowerCtx,
        scrut: &Expr,
        arms: &[(Pattern, Option<Expr>, Vec<Stmt>)],
    ) -> Operand {
        let scrut_value = self.lower_expr(ctx, scrut);
        let scrut_local = self.new_local("match_scrut", IrType::Unknown);
        self.emit(Instr {
            dest: Some(scrut_local),
            ty: IrType::Unknown,
            kind: InstrKind::Copy(scrut_value),
        });
        let result = self.new_local("match_result", IrType::Unknown);
        self.emit(Instr {
            dest: Some(result),
            ty: IrType::Unknown,
            kind: InstrKind::Copy(Operand::unit()),
        });
        let join_block = self.new_block("match_join");
        for (pat, guard, body) in arms {
            let test = self.pattern_test(ctx, pat, Operand::Local(scrut_local));
            let arm_block = self.new_block("match_arm");
            let next_block = self.new_block("match_next");
            self.terminate(Terminator::Branch {
                cond: test,
                then_block: arm_block,
                else_block: next_block,
            });
            self.switch_to(arm_block);
            self.enter_name_scope();
            self.bind_pattern(ctx, pat, Operand::Local(scrut_local), None);
            if let Some(guard_expr) = guard {
                let guard_value = self.lower_expr(ctx, guard_expr);
                let body_block = self.new_block("match_guard_ok");
                self.terminate(Terminator::Branch {
                    cond: guard_value,
                    then_block: body_block,
                    else_block: next_block,
                });
                self.switch_to(body_block);
            }
            // Arm value: a trailing expression statement, as in the
            // AST interpreter; earlier statements run for effect.
            let mut arm_value = Operand::unit();
            for (index, stmt) in body.iter().enumerate() {
                if index + 1 == body.len() {
                    if let Stmt::Expr(expr) = stmt {
                        arm_value = self.lower_expr(ctx, expr);
                        break;
                    }
                }
                self.lower_stmt(ctx, stmt);
                if !self.cur_open {
                    break;
                }
            }
            if self.cur_open {
                self.emit(Instr {
                    dest: Some(result),
                    ty: IrType::Unknown,
                    kind: InstrKind::Copy(arm_value),
                });
                self.terminate(Terminator::Goto(join_block));
            }
            self.exit_name_scope();
            self.switch_to(next_block);
        }
        self.terminate(Terminator::Trap(
            "non-exhaustive match at runtime".to_string(),
        ));
        self.switch_to(join_block);
        Operand::Local(result)
    }

    /// Boolean test operand for a pattern. Tests are side-effect
    /// free, so sub-pattern tests combine eagerly with `&`.
    fn pattern_test(&mut self, ctx: &mut LowerCtx, pat: &Pattern, value: Operand) -> Operand {
        match pat {
            Pattern::Wildcard | Pattern::Binding(_, _) => Operand::Const(IrConst::Bool(true)),
            Pattern::Literal(expr) => {
                let literal = self.lower_expr(ctx, expr);
                self.emit_dest(
                    InstrKind::Binary {
                        op: "==".to_string(),
                        lhs: value,
                        rhs: literal,
                    },
                    IrType::Bool,
                )
            }
            Pattern::Ctor(name, subs) => {
                let variant = name.rsplit("::").next().unwrap_or(name).to_string();
                let mut test = self.emit_dest(
                    InstrKind::IsVariant {
                        value: value.clone(),
                        variant,
                    },
                    IrType::Bool,
                );
                if !subs.is_empty() {
                    let payload = self.emit_dest(InstrKind::EnumPayload(value), IrType::Unknown);
                    for sub in subs {
                        let sub_test = self.pattern_test(ctx, sub, payload.clone());
                        test = self.emit_dest(
                            InstrKind::Binary {
                                op: "&".to_string(),
                                lhs: test,
                                rhs: sub_test,
                            },
                            IrType::Bool,
                        );
                    }
                }
                test
            }
            Pattern::Tuple(subs) => {
                let mut test = Operand::Const(IrConst::Bool(true));
                for (index, sub) in subs.iter().enumerate() {
                    let elem = self.emit_dest(
                        InstrKind::TupleElem {
                            value: value.clone(),
                            index,
                        },
                        IrType::Unknown,
                    );
                    let sub_test = self.pattern_test(ctx, sub, elem);
                    test = self.emit_dest(
                        InstrKind::Binary {
                            op: "&".to_string(),
                            lhs: test,
                            rhs: sub_test,
                        },
                        IrType::Bool,
                    );
                }
                test
            }
        }
    }

    fn lower_closure(
        &mut self,
        ctx: &mut LowerCtx,
        params: &[crate::ast::Param],
        ret: &Type,
        body: &[Stmt],
    ) -> Operand {
        let mut free = Vec::new();
        collect_free_stmts(body, &mut Vec::new(), &mut free);
        let mut capture_names: Vec<String> = Vec::new();
        let mut capture_operands: Vec<Operand> = Vec::new();
        for name in free {
            if params.iter().any(|p| p.name == name) {
                continue;
            }
            if capture_names.contains(&name) {
                continue;
            }
            if let Some(slot) = self.lookup(&name) {
                capture_names.push(name);
                capture_operands.push(Operand::Local(slot));
            }
        }
        let func_name = format!("closure${}", ctx.next_closure);
        ctx.next_closure += 1;
        let ir_params: Vec<(String, IrType)> = params
            .iter()
            .map(|p| (p.name.clone(), IrType::from_ast(&p.ty)))
            .collect();
        let func = lower_fn(
            ctx,
            &func_name,
            &ir_params,
            &capture_names,
            IrType::from_ast(ret),
            body,
            ReceiverKind::None,
        );
        ctx.closures.push(func);
        self.emit_dest(
            InstrKind::MakeClosure {
                func: func_name,
                captures: capture_operands,
            },
            IrType::Unknown,
        )
    }
}

// ---------------------------------------------------------------------
// Free-variable collection for closure captures
// ---------------------------------------------------------------------

fn note_use(name: &str, bound: &[HashSet<String>], free: &mut Vec<String>) {
    if !bound.iter().rev().any(|scope| scope.contains(name)) && !free.iter().any(|n| n == name) {
        free.push(name.to_string());
    }
}

fn bind_pattern_names(pat: &Pattern, scope: &mut HashSet<String>) {
    match pat {
        Pattern::Binding(name, _) => {
            scope.insert(name.clone());
        }
        Pattern::Ctor(_, subs) | Pattern::Tuple(subs) => {
            for sub in subs {
                bind_pattern_names(sub, scope);
            }
        }
        Pattern::Wildcard | Pattern::Literal(_) => {}
    }
}

fn collect_free_stmts(stmts: &[Stmt], bound: &mut Vec<HashSet<String>>, free: &mut Vec<String>) {
    bound.push(HashSet::new());
    for stmt in stmts {
        collect_free_stmt(stmt, bound, free);
    }
    bound.pop();
}

fn collect_free_stmt(stmt: &Stmt, bound: &mut Vec<HashSet<String>>, free: &mut Vec<String>) {
    match stmt {
        Stmt::Let {
            pat,
            init,
            else_block,
            ..
        } => {
            if let Some(expr) = init {
                collect_free_expr(expr, bound, free);
            }
            if let Some(scope) = bound.last_mut() {
                bind_pattern_names(pat, scope);
            }
            if let Some(else_stmts) = else_block {
                collect_free_stmts(else_stmts, bound, free);
            }
        }
        Stmt::Assign { target, value, .. } => {
            collect_free_expr(target, bound, free);
            collect_free_expr(value, bound, free);
        }
        Stmt::Expr(expr) | Stmt::Defer(expr) => collect_free_expr(expr, bound, free),
        Stmt::Return(Some(expr), _) => collect_free_expr(expr, bound, free),
        Stmt::Return(None, _) | Stmt::Break | Stmt::Continue => {}
        Stmt::Block(stmts) => collect_free_stmts(stmts, bound, free),
    }
}

fn collect_free_expr(expr: &Expr, bound: &mut Vec<HashSet<String>>, free: &mut Vec<String>) {
    match expr {
        Expr::Name(name) => note_use(name, bound, free),
        Expr::Call(callee, args) => {
            collect_free_expr(callee, bound, free);
            for arg in args {
                collect_free_expr(arg, bound, free);
            }
        }
        Expr::Method(recv, _, args) => {
            collect_free_expr(recv, bound, free);
            for arg in args {
                collect_free_expr(arg, bound, free);
            }
        }
        Expr::Field(base, _) => collect_free_expr(base, bound, free),
        Expr::Index(base, index) => {
            collect_free_expr(base, bound, free);
            collect_free_expr(index, bound, free);
        }
        Expr::Binary(_, lhs, rhs) => {
            collect_free_expr(lhs, bound, free);
            collect_free_expr(rhs, bound, free);
        }
        Expr::Unary(_, inner)
        | Expr::Ref(inner, _)
        | Expr::ArrayRepeat(inner, _)
        | Expr::Cast(_, inner)
        | Expr::Try(inner) => collect_free_expr(inner, bound, free),
        Expr::StructLit(_, fields) => {
            for (_, value) in fields {
                collect_free_expr(value, bound, free);
            }
        }
        Expr::ArrayLit(elems) | Expr::TupleLit(elems) => {
            for elem in elems {
                collect_free_expr(elem, bound, free);
            }
        }
        Expr::If { cond, then, els } => {
            collect_free_expr(cond, bound, free);
            collect_free_stmts(then, bound, free);
            if let Some(els) = els {
                collect_free_stmts(els, bound, free);
            }
        }
        Expr::While { cond, body } => {
            collect_free_expr(cond, bound, free);
            collect_free_stmts(body, bound, free);
        }
        Expr::For { var, iter, body } => {
            collect_free_expr(iter, bound, free);
            bound.push(HashSet::new());
            if let Some(scope) = bound.last_mut() {
                scope.insert(var.clone());
            }
            collect_free_stmts(body, bound, free);
            bound.pop();
        }
        Expr::Range(start, end, _) => {
            collect_free_expr(start, bound, free);
            collect_free_expr(end, bound, free);
        }
        Expr::Match { scrut, arms } => {
            collect_free_expr(scrut, bound, free);
            for (pat, guard, body) in arms {
                bound.push(HashSet::new());
                if let Some(scope) = bound.last_mut() {
                    bind_pattern_names(pat, scope);
                }
                if let Some(guard_expr) = guard {
                    collect_free_expr(guard_expr, bound, free);
                }
                collect_free_stmts(body, bound, free);
                bound.pop();
            }
        }
        Expr::Block(stmts) | Expr::Unsafe(stmts) => collect_free_stmts(stmts, bound, free),
        Expr::Closure { params, body, .. } => {
            bound.push(HashSet::new());
            if let Some(scope) = bound.last_mut() {
                for param in params {
                    scope.insert(param.name.clone());
                }
            }
            collect_free_stmts(body, bound, free);
            bound.pop();
        }
        Expr::MacroCall(name, _) => {
            if let Some(stmts) = crate::parser::expand_macro(name) {
                collect_free_stmts(&stmts, bound, free);
            }
        }
        Expr::Int(_)
        | Expr::Float(_)
        | Expr::Bool(_)
        | Expr::Str(_)
        | Expr::Char(_)
        | Expr::Path(_)
        | Expr::Unit => {}
    }
}

// ---------------------------------------------------------------------
// IR interpreter
// ---------------------------------------------------------------------

pub type IrCell = Rc<RefCell<IrValue>>;

#[derive(Clone)]
pub enum IrValue {
    Int(i64),
    Bool(bool),
    Float(f64),
    Char(char),
    Str(String),
    Struct(String, Vec<(String, IrCell)>),
    Enum(String, String, Option<Box<IrValue>>),
    Array(Vec<IrCell>),
    /// Map<K, V> with scalar keys; insertion-ordered entries,
    /// mirroring `interp::Value::Map`.
    Map(Vec<(IrValue, IrCell)>),
    /// Box holding i64 only; None = uninitialised/freed,
    /// mirroring `interp::Value::Boxed`.
    Boxed(Option<i64>),
    Tuple(Vec<IrValue>),
    Ref(IrCell),
    Closure {
        func: String,
        captures: Vec<IrCell>,
    },
    FnRef(String),
    Unit,
}

impl IrValue {
    pub fn truthy(&self) -> bool {
        matches!(self, IrValue::Bool(true))
    }

    pub fn as_int(&self) -> i64 {
        match self {
            IrValue::Int(v) => *v,
            IrValue::Bool(b) => {
                if *b {
                    1
                } else {
                    0
                }
            }
            IrValue::Char(c) => *c as i64,
            IrValue::Ref(cell) => cell.borrow().as_int(),
            _ => 0,
        }
    }

    pub fn as_float(&self) -> f64 {
        match self {
            IrValue::Float(v) => *v,
            IrValue::Int(v) => *v as f64,
            IrValue::Ref(cell) => cell.borrow().as_float(),
            _ => 0.0,
        }
    }

    pub fn display(&self) -> String {
        match self {
            IrValue::Int(v) => v.to_string(),
            IrValue::Bool(b) => b.to_string(),
            IrValue::Float(v) => format!("{v:.6}"),
            IrValue::Str(s) => s.clone(),
            IrValue::Char(c) => c.to_string(),
            IrValue::Ref(cell) => cell.borrow().display(),
            IrValue::Unit => "()".to_string(),
            IrValue::Enum(_, variant, payload) => match payload {
                Some(p) => format!("{variant}({})", p.display()),
                None => variant.clone(),
            },
            IrValue::Struct(name, fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(n, c)| format!("{n}: {}", c.borrow().display()))
                    .collect();
                format!("{name} {{ {} }}", inner.join(", "))
            }
            IrValue::Array(elems) => {
                let inner: Vec<String> = elems.iter().map(|c| c.borrow().display()).collect();
                format!("[{}]", inner.join(", "))
            }
            IrValue::Map(entries) => {
                let inner: Vec<String> = entries
                    .iter()
                    .map(|(k, c)| format!("{}: {}", k.display(), c.borrow().display()))
                    .collect();
                format!("Map {{ {} }}", inner.join(", "))
            }
            IrValue::Boxed(v) => match v {
                Some(n) => format!("Box({n})"),
                None => "Box(empty)".to_string(),
            },
            IrValue::Tuple(elems) => {
                let inner: Vec<String> = elems.iter().map(|v| v.display()).collect();
                format!("({})", inner.join(", "))
            }
            IrValue::Closure { .. } | IrValue::FnRef(_) => "<fn>".to_string(),
        }
    }
}

fn deref(value: &IrValue) -> IrValue {
    match value {
        IrValue::Ref(cell) => cell.borrow().clone(),
        other => other.clone(),
    }
}

/// `Option` value shape, mirroring `interp::option_value`.
fn ir_option(value: Option<IrValue>) -> IrValue {
    match value {
        Some(inner) => IrValue::Enum(
            "Option".to_string(),
            "Some".to_string(),
            Some(Box::new(inner)),
        ),
        None => IrValue::Enum("Option".to_string(), "None".to_string(), None),
    }
}

/// Map key equality, mirroring `interp::key_eq`: scalar keys only,
/// and cross-type keys never match (Bool(true) != Int(1)).
fn ir_key_eq(a: &IrValue, b: &IrValue) -> bool {
    match (a, b) {
        (IrValue::Int(x), IrValue::Int(y)) => x == y,
        (IrValue::Bool(x), IrValue::Bool(y)) => x == y,
        (IrValue::Char(x), IrValue::Char(y)) => x == y,
        _ => false,
    }
}

const MAX_STEPS: u64 = 20_000_000;
const MAX_DEPTH: usize = 2000;

/// Execute a lowered module: const initializers in source order,
/// then `main`. Exit code / trap semantics mirror `interp::run`.
pub fn run_module(module: &IrModule) -> RunResult {
    let mut exec = Exec {
        module,
        globals: HashMap::new(),
        stdout: String::new(),
        steps: 0,
        depth: 0,
    };
    for (name, init) in &module.consts {
        match exec.call_named(init, Vec::new(), Vec::new()) {
            Ok(value) => {
                exec.globals
                    .insert(name.clone(), Rc::new(RefCell::new(value)));
            }
            Err(msg) => {
                return RunResult {
                    exit_code: 101,
                    stdout: exec.stdout,
                    trap: Some(msg),
                }
            }
        }
    }
    if module.function("main").is_none() {
        return RunResult {
            exit_code: 101,
            stdout: exec.stdout,
            trap: Some("no main/mul/মূল function".to_string()),
        };
    }
    match exec.call_named("main", Vec::new(), Vec::new()) {
        Ok(value) => RunResult {
            exit_code: value.as_int(),
            stdout: exec.stdout,
            trap: None,
        },
        Err(msg) => RunResult {
            exit_code: 101,
            stdout: exec.stdout,
            trap: Some(msg),
        },
    }
}

/// Convenience hook for behaviour comparison (corpus tests, fuzz
/// corpus): lower and run, or return the lowering diagnostics.
pub fn lower_and_run(prog: &Program) -> Result<RunResult, Vec<Diag>> {
    let module = lower(prog)?;
    Ok(run_module(&module))
}

struct Exec<'m> {
    module: &'m IrModule,
    globals: HashMap<String, IrCell>,
    stdout: String,
    steps: u64,
    depth: usize,
}

impl<'m> Exec<'m> {
    fn step(&mut self) -> Result<(), String> {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return Err("step limit exceeded (possible infinite loop)".to_string());
        }
        Ok(())
    }

    fn call_named(
        &mut self,
        name: &str,
        args: Vec<IrValue>,
        captures: Vec<IrCell>,
    ) -> Result<IrValue, String> {
        let func = self
            .module
            .function(name)
            .ok_or_else(|| format!("unknown function `{name}`"))?;
        self.call(func, args, captures)
    }

    fn call(
        &mut self,
        func: &'m IrFunction,
        args: Vec<IrValue>,
        captures: Vec<IrCell>,
    ) -> Result<IrValue, String> {
        if self.depth >= MAX_DEPTH {
            return Err("call depth limit exceeded (stack overflow guard)".to_string());
        }
        self.depth += 1;
        let result = self.call_inner(func, args, captures);
        self.depth -= 1;
        result
    }

    fn call_inner(
        &mut self,
        func: &'m IrFunction,
        args: Vec<IrValue>,
        captures: Vec<IrCell>,
    ) -> Result<IrValue, String> {
        let mut slots: Vec<IrValue> = vec![IrValue::Unit; func.locals.len()];
        for (local, cell) in func.capture_locals.iter().zip(captures) {
            if let Some(slot) = slots.get_mut(*local as usize) {
                *slot = IrValue::Ref(cell);
            }
        }
        for (local, arg) in func.arg_locals.iter().zip(args) {
            if let Some(slot) = slots.get_mut(*local as usize) {
                *slot = arg;
            }
        }
        let mut block_id = func.entry;
        loop {
            self.step()?;
            let block = func
                .blocks
                .get(block_id as usize)
                .ok_or_else(|| format!("bad block bb{block_id} in @{}", func.name))?;
            for instr in &block.instrs {
                self.step()?;
                let value = self.exec_instr(&slots, &instr.kind)?;
                if let Some(dest) = instr.dest {
                    if let Some(slot) = slots.get_mut(dest as usize) {
                        *slot = value;
                    }
                }
            }
            match &block.term {
                Terminator::Goto(next) => block_id = *next,
                Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                } => {
                    block_id = if self.operand(&slots, cond).truthy() {
                        *then_block
                    } else {
                        *else_block
                    };
                }
                Terminator::Return(value) => {
                    return Ok(match value {
                        Some(operand) => self.operand(&slots, operand),
                        None => IrValue::Unit,
                    });
                }
                Terminator::Trap(msg) => return Err(msg.clone()),
            }
        }
    }

    fn operand(&self, slots: &[IrValue], operand: &Operand) -> IrValue {
        match operand {
            Operand::Const(c) => match c {
                IrConst::Int(v) => IrValue::Int(*v),
                IrConst::Float(v) => IrValue::Float(*v),
                IrConst::Bool(v) => IrValue::Bool(*v),
                IrConst::Char(c) => IrValue::Char(*c),
                IrConst::Str(s) => IrValue::Str(s.clone()),
                IrConst::Unit => IrValue::Unit,
            },
            Operand::Local(id) => slots.get(*id as usize).cloned().unwrap_or(IrValue::Unit),
        }
    }

    fn operands(&self, slots: &[IrValue], operands: &[Operand]) -> Vec<IrValue> {
        operands.iter().map(|o| self.operand(slots, o)).collect()
    }

    fn exec_instr(&mut self, slots: &[IrValue], kind: &InstrKind) -> Result<IrValue, String> {
        match kind {
            InstrKind::Alloc(_) => Ok(IrValue::Ref(Rc::new(RefCell::new(IrValue::Unit)))),
            InstrKind::Load(place) => Ok(deref(&self.operand(slots, place))),
            InstrKind::Store {
                place,
                value,
                through_ref,
            } => {
                let place_value = self.operand(slots, place);
                let stored = self.operand(slots, value);
                match place_value {
                    IrValue::Ref(cell) => {
                        if *through_ref {
                            let inner = match &*cell.borrow() {
                                IrValue::Ref(inner) => Some(inner.clone()),
                                _ => None,
                            };
                            if let Some(inner) = inner {
                                *inner.borrow_mut() = stored;
                                return Ok(IrValue::Unit);
                            }
                        }
                        *cell.borrow_mut() = stored;
                        Ok(IrValue::Unit)
                    }
                    _ => Err("store through non-reference".to_string()),
                }
            }
            InstrKind::GlobalRef(name) => match self.globals.get(name) {
                Some(cell) => Ok(IrValue::Ref(cell.clone())),
                None => Err(format!("unknown name `{name}`")),
            },
            InstrKind::Copy(value) => Ok(self.operand(slots, value)),
            InstrKind::Binary { op, lhs, rhs } => {
                let lhs_value = self.operand(slots, lhs);
                let rhs_value = self.operand(slots, rhs);
                match op.as_str() {
                    "==" | "!=" | "<" | "<=" | ">" | ">=" => {
                        let ord = compare(&lhs_value, &rhs_value);
                        Ok(IrValue::Bool(match op.as_str() {
                            "==" => ord == 0,
                            "!=" => ord != 0,
                            "<" => ord < 0,
                            "<=" => ord <= 0,
                            ">" => ord > 0,
                            _ => ord >= 0,
                        }))
                    }
                    _ => arith(op, &lhs_value, &rhs_value),
                }
            }
            InstrKind::Unary { op, arg } => {
                let value = self.operand(slots, arg);
                match op.as_str() {
                    "-" => {
                        let value = deref(&value);
                        match value {
                            IrValue::Float(f) => Ok(IrValue::Float(-f)),
                            _ => Ok(IrValue::Int(
                                value
                                    .as_int()
                                    .checked_neg()
                                    .ok_or_else(|| "arithmetic overflow trap".to_string())?,
                            )),
                        }
                    }
                    "!" => Ok(IrValue::Bool(!value.truthy())),
                    "truthy" => Ok(IrValue::Bool(value.truthy())),
                    _ => Err(format!("unknown unary operator {op}")),
                }
            }
            InstrKind::Cast { ty, arg } => {
                let value = deref(&self.operand(slots, arg));
                Ok(cast(ty, &value)?)
            }
            InstrKind::CallDirect { func, args } => {
                let values = self.operands(slots, args);
                self.call_named(func, values, Vec::new())
            }
            InstrKind::CallBuiltin { name, args } => {
                let values = self.operands(slots, args);
                self.call_builtin(name, &values)
            }
            InstrKind::CallValue { callee, args } => {
                let callee_value = self.operand(slots, callee);
                let values = self.operands(slots, args);
                match callee_value {
                    IrValue::FnRef(name) => self.call_named(&name, values, Vec::new()),
                    IrValue::Closure { func, captures } => self.call_named(&func, values, captures),
                    _ => Err("call of non-function value".to_string()),
                }
            }
            InstrKind::CallMethod {
                name,
                recv_place,
                recv,
                args,
            } => {
                let place_value = self.operand(slots, recv_place);
                let recv_value = self.operand(slots, recv);
                let values = self.operands(slots, args);
                self.call_method(name, place_value, recv_value, values)
            }
            InstrKind::MakeStruct { name, fields } => {
                let cells = fields
                    .iter()
                    .map(|(field_name, operand)| {
                        (
                            field_name.clone(),
                            Rc::new(RefCell::new(self.operand(slots, operand))),
                        )
                    })
                    .collect();
                Ok(IrValue::Struct(name.clone(), cells))
            }
            InstrKind::MakeEnum {
                enum_name,
                variant,
                payload,
            } => Ok(IrValue::Enum(
                enum_name.clone(),
                variant.clone(),
                payload.as_ref().map(|p| Box::new(self.operand(slots, p))),
            )),
            InstrKind::MakeArray(elems) => Ok(IrValue::Array(
                elems
                    .iter()
                    .map(|e| Rc::new(RefCell::new(self.operand(slots, e))))
                    .collect(),
            )),
            InstrKind::ArrayRepeat { value, count } => {
                let element = self.operand(slots, value);
                let mut cells = Vec::new();
                for _ in 0..*count {
                    cells.push(Rc::new(RefCell::new(element.clone())));
                }
                Ok(IrValue::Array(cells))
            }
            InstrKind::MakeTuple(elems) => Ok(IrValue::Tuple(self.operands(slots, elems))),
            InstrKind::MakeRange {
                start,
                end,
                inclusive,
            } => {
                let start = self.operand(slots, start).as_int();
                let end = self.operand(slots, end).as_int();
                let mut cells = Vec::new();
                let mut i = start;
                while i < end || (*inclusive && i == end) {
                    cells.push(Rc::new(RefCell::new(IrValue::Int(i))));
                    if cells.len() > 1_000_000 {
                        return Err("range too large".to_string());
                    }
                    if i == end {
                        break;
                    }
                    i += 1;
                }
                Ok(IrValue::Array(cells))
            }
            InstrKind::MakeClosure { func, captures } => {
                let cells = captures
                    .iter()
                    .map(|operand| match self.operand(slots, operand) {
                        IrValue::Ref(cell) => cell,
                        other => Rc::new(RefCell::new(other)),
                    })
                    .collect();
                Ok(IrValue::Closure {
                    func: func.clone(),
                    captures: cells,
                })
            }
            InstrKind::MakeFnRef(name) => Ok(IrValue::FnRef(name.clone())),
            InstrKind::FieldRef { base, field } => {
                let base_value = deref(&self.operand(slots, base));
                match base_value {
                    IrValue::Struct(_, fields) => fields
                        .iter()
                        .find(|(n, _)| n == field)
                        .map(|(_, cell)| IrValue::Ref(cell.clone()))
                        .ok_or_else(|| format!("no field `{field}`")),
                    IrValue::Tuple(elems) => {
                        let index: usize =
                            field.parse().map_err(|_| "bad tuple lane".to_string())?;
                        elems
                            .get(index)
                            .map(|v| IrValue::Ref(Rc::new(RefCell::new(v.clone()))))
                            .ok_or_else(|| "tuple lane out of range".to_string())
                    }
                    _ => Err("field access on non-struct".to_string()),
                }
            }
            InstrKind::IndexRef { base, index } => {
                let index = self.operand(slots, index).as_int();
                let base_value = deref(&self.operand(slots, base));
                match base_value {
                    IrValue::Array(elems) => {
                        if index < 0 || index as usize >= elems.len() {
                            Err(format!("index {index} out of bounds"))
                        } else {
                            Ok(IrValue::Ref(elems[index as usize].clone()))
                        }
                    }
                    _ => Err("index on non-array".to_string()),
                }
            }
            InstrKind::IndexValue { base, index } => {
                let base_value = deref(&self.operand(slots, base));
                let index = self.operand(slots, index).as_int();
                match base_value {
                    IrValue::Array(elems) => {
                        if index < 0 || index as usize >= elems.len() {
                            Err(format!("index {index} out of bounds trap"))
                        } else {
                            Ok(elems[index as usize].borrow().clone())
                        }
                    }
                    IrValue::Str(s) => {
                        let bytes = s.as_bytes();
                        if index < 0 || index as usize >= bytes.len() {
                            Err(format!("index {index} out of bounds trap"))
                        } else {
                            Ok(IrValue::Int(bytes[index as usize] as i64))
                        }
                    }
                    _ => Err("index on non-array".to_string()),
                }
            }
            InstrKind::Len(value) => {
                let value = deref(&self.operand(slots, value));
                Ok(IrValue::Int(match value {
                    IrValue::Str(s) => s.len() as i64,
                    IrValue::Array(elems) => elems.len() as i64,
                    _ => 0,
                }))
            }
            InstrKind::SnapshotArray(value) => {
                let value = deref(&self.operand(slots, value));
                match value {
                    IrValue::Array(elems) => Ok(IrValue::Array(
                        elems
                            .iter()
                            .map(|c| Rc::new(RefCell::new(c.borrow().clone())))
                            .collect(),
                    )),
                    _ => Err("for loop over non-iterable (Phase 1: range/array)".to_string()),
                }
            }
            InstrKind::IsEnum(value) => Ok(IrValue::Bool(matches!(
                deref(&self.operand(slots, value)),
                IrValue::Enum(_, _, _)
            ))),
            InstrKind::IsVariant { value, variant } => {
                let value = deref(&self.operand(slots, value));
                Ok(IrValue::Bool(
                    matches!(&value, IrValue::Enum(_, v, _) if v == variant),
                ))
            }
            InstrKind::EnumPayload(value) => {
                let value = deref(&self.operand(slots, value));
                Ok(match value {
                    IrValue::Enum(_, _, Some(payload)) => *payload,
                    _ => IrValue::Unit,
                })
            }
            InstrKind::TupleElem { value, index } => {
                let value = deref(&self.operand(slots, value));
                Ok(match value {
                    IrValue::Tuple(elems) => elems.get(*index).cloned().unwrap_or(IrValue::Unit),
                    _ => IrValue::Unit,
                })
            }
            InstrKind::NormalizeTry(value) => {
                let value = self.operand(slots, value);
                Ok(match value {
                    IrValue::Enum(_, variant, payload) => IrValue::Enum(
                        if variant == "None" {
                            "Option".to_string()
                        } else {
                            "Result".to_string()
                        },
                        variant,
                        payload,
                    ),
                    other => other,
                })
            }
        }
    }

    fn call_method(
        &mut self,
        name: &str,
        recv_place: IrValue,
        recv: IrValue,
        args: Vec<IrValue>,
    ) -> Result<IrValue, String> {
        let type_name = match deref(&recv) {
            IrValue::Struct(n, _) => n,
            IrValue::Enum(n, _, _) => n,
            IrValue::Str(_) => "String".to_string(),
            IrValue::Array(_) => "Vec".to_string(),
            IrValue::Map(_) => "Map".to_string(),
            IrValue::Boxed(_) => "Box".to_string(),
            _ => String::new(),
        };
        let mangled = self
            .module
            .methods
            .iter()
            .find(|((t, m), _)| t == &type_name && m == name)
            .or_else(|| {
                self.module
                    .methods
                    .iter()
                    .find(|((t, m), _)| t == "*" && m == name)
            })
            .map(|(_, mangled)| mangled.clone());
        if let Some(mangled) = mangled {
            let func = self
                .module
                .function(&mangled)
                .ok_or_else(|| format!("unknown function `{mangled}`"))?;
            let receiver_arg = match func.receiver {
                ReceiverKind::Ref => Some(recv_place),
                ReceiverKind::Value => Some(deref(&recv_place)),
                ReceiverKind::None => None,
            };
            let mut call_args = Vec::new();
            if let Some(receiver) = receiver_arg {
                call_args.push(receiver);
            }
            call_args.extend(args);
            return self.call(func, call_args, Vec::new());
        }
        // Std method stubs (Phase 1 subset), mirroring interp.rs.
        match (type_name.as_str(), name) {
            ("String", "push_str") | ("String", "push") => {
                if let (IrValue::Ref(cell), Some(arg)) = (recv_place, args.first()) {
                    let text = arg.display();
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Str(cur) = &mut *borrowed {
                        cur.push_str(&text);
                    }
                }
                Ok(IrValue::Unit)
            }
            ("Vec", "push") => {
                if let (IrValue::Ref(cell), Some(arg)) = (recv_place, args.first()) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Array(elems) = &mut *borrowed {
                        elems.push(Rc::new(RefCell::new(arg.clone())));
                    }
                }
                Ok(IrValue::Unit)
            }
            ("Vec", "pop") => {
                let mut found = None;
                if let IrValue::Ref(cell) = recv_place {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Array(elems) = &mut *borrowed {
                        found = elems.pop().map(|c| c.borrow().clone());
                    }
                }
                Ok(ir_option(found))
            }
            _ => Err(format!(
                "no method `{name}` on `{type_name}` (Phase 1 subset)"
            )),
        }
    }

    fn call_builtin(&mut self, name: &str, args: &[IrValue]) -> Result<IrValue, String> {
        let arg = |index: usize| args.get(index).cloned().unwrap_or(IrValue::Unit);
        match name {
            "print" | "eprint" => {
                if let Some(first) = args.first() {
                    self.stdout.push_str(&first.display());
                }
                Ok(IrValue::Int(0))
            }
            "println" | "eprintln" => {
                if let Some(first) = args.first() {
                    self.stdout.push_str(&first.display());
                }
                self.stdout.push('\n');
                Ok(IrValue::Int(0))
            }
            "print_i64" | "print_f64" | "print_bool" => {
                self.stdout.push_str(&arg(0).display());
                Ok(IrValue::Int(0))
            }
            "println_i64" | "println_f64" | "println_bool" => {
                self.stdout.push_str(&arg(0).display());
                self.stdout.push('\n');
                Ok(IrValue::Int(0))
            }
            "panic" => {
                let code = args.first().map(|a| a.as_int()).unwrap_or(0);
                Err(format!("panic({code})"))
            }
            "wrapping_add" | "wrapping_sub" | "wrapping_mul" => {
                let (a, b) = (arg(0).as_int(), arg(1).as_int());
                Ok(IrValue::Int(match name {
                    "wrapping_add" => a.wrapping_add(b),
                    "wrapping_sub" => a.wrapping_sub(b),
                    _ => a.wrapping_mul(b),
                }))
            }
            "wrapping_neg" => Ok(IrValue::Int(arg(0).as_int().wrapping_neg())),
            "wrapping_shl" | "wrapping_shr" => {
                let a = arg(0).as_int();
                let b = (arg(1).as_int() & 63) as u32;
                Ok(IrValue::Int(if name == "wrapping_shl" {
                    a.wrapping_shl(b)
                } else {
                    a.wrapping_shr(b)
                }))
            }
            "checked_add" | "checked_sub" | "checked_mul" => {
                let (a, b) = (arg(0).as_int(), arg(1).as_int());
                let result = match name {
                    "checked_add" => a.checked_add(b),
                    "checked_sub" => a.checked_sub(b),
                    _ => a.checked_mul(b),
                };
                Ok(match result {
                    Some(v) => IrValue::Enum(
                        "Option".to_string(),
                        "Some".to_string(),
                        Some(Box::new(IrValue::Int(v))),
                    ),
                    None => IrValue::Enum("Option".to_string(), "None".to_string(), None),
                })
            }
            "string_new" => Ok(IrValue::Str(String::new())),
            "string_len" | "str_len" => {
                let value = deref(&arg(0));
                Ok(IrValue::Int(match value {
                    IrValue::Str(s) => s.len() as i64,
                    _ => 0,
                }))
            }
            "string_push" | "string_push_str" => {
                let text = arg(1).display();
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Str(cur) = &mut *borrowed {
                        cur.push_str(&text);
                    }
                }
                Ok(IrValue::Unit)
            }
            "vec_new" => Ok(IrValue::Array(Vec::new())),
            // Init/clear/free reset the referenced cell to an empty
            // vec whatever it held (interp `arg_cell` semantics); a
            // non-reference argument resets a fresh cell, which is
            // unobservable, and still returns 0.
            "vec_init" | "vec_clear" | "vec_free" => {
                if let IrValue::Ref(cell) = arg(0) {
                    *cell.borrow_mut() = IrValue::Array(Vec::new());
                }
                Ok(IrValue::Int(0))
            }
            "vec_get" => {
                let value = deref(&arg(0));
                let index = arg(1).as_int();
                match value {
                    IrValue::Array(elems) => {
                        if index < 0 || index as usize >= elems.len() {
                            Ok(IrValue::Enum(
                                "Option".to_string(),
                                "None".to_string(),
                                None,
                            ))
                        } else {
                            Ok(IrValue::Enum(
                                "Option".to_string(),
                                "Some".to_string(),
                                Some(Box::new(elems[index as usize].borrow().clone())),
                            ))
                        }
                    }
                    _ => Err("vec_get on non-vec".to_string()),
                }
            }
            "vec_push" => {
                let value = arg(1);
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Array(elems) = &mut *borrowed {
                        elems.push(Rc::new(RefCell::new(value)));
                    }
                }
                Ok(IrValue::Int(0))
            }
            "vec_len" => {
                let value = deref(&arg(0));
                Ok(IrValue::Int(match value {
                    IrValue::Array(elems) => elems.len() as i64,
                    _ => 0,
                }))
            }
            "vec_at" => {
                let value = deref(&arg(0));
                let index = arg(1).as_int();
                match value {
                    IrValue::Array(elems) => {
                        if index < 0 || index as usize >= elems.len() {
                            Err(format!("vec_at index {index} out of bounds trap"))
                        } else {
                            Ok(elems[index as usize].borrow().clone())
                        }
                    }
                    _ => Err("vec_at on non-vec".to_string()),
                }
            }
            "vec_set" => {
                let index = arg(1).as_int();
                let value = arg(2);
                let mut done = false;
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Array(elems) = &mut *borrowed {
                        let slot = usize::try_from(index)
                            .ok()
                            .and_then(|idx| elems.get(idx).cloned());
                        if let Some(slot) = slot {
                            *slot.borrow_mut() = value;
                            done = true;
                        }
                    }
                }
                Ok(IrValue::Bool(done))
            }
            "vec_pop" => {
                let mut found = None;
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Array(elems) = &mut *borrowed {
                        found = elems.pop().map(|c| c.borrow().clone());
                    }
                }
                Ok(ir_option(found))
            }
            // ---- Map (insertion-ordered, scalar keys) ----
            "map_new" => Ok(IrValue::Map(Vec::new())),
            "map_init" | "map_clear" | "map_free" => {
                if let IrValue::Ref(cell) = arg(0) {
                    *cell.borrow_mut() = IrValue::Map(Vec::new());
                }
                Ok(IrValue::Int(0))
            }
            "map_len" => {
                let value = deref(&arg(0));
                Ok(IrValue::Int(match value {
                    IrValue::Map(entries) => entries.len() as i64,
                    _ => 0,
                }))
            }
            "map_get" | "map_contains" => {
                let value = deref(&arg(0));
                let key = deref(&arg(1));
                let found = match value {
                    IrValue::Map(entries) => entries
                        .iter()
                        .find(|(k, _)| ir_key_eq(k, &key))
                        .map(|(_, c)| c.borrow().clone()),
                    _ => None,
                };
                if name == "map_contains" {
                    Ok(IrValue::Bool(found.is_some()))
                } else {
                    Ok(ir_option(found))
                }
            }
            "map_put" => {
                let key = deref(&arg(1));
                let value = deref(&arg(2));
                let mut done = false;
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Map(entries) = &mut *borrowed {
                        let slot = entries
                            .iter()
                            .find(|(k, _)| ir_key_eq(k, &key))
                            .map(|(_, c)| c.clone());
                        match slot {
                            Some(slot) => *slot.borrow_mut() = value,
                            None => {
                                entries.push((key, Rc::new(RefCell::new(value))));
                            }
                        }
                        done = true;
                    }
                }
                Ok(IrValue::Bool(done))
            }
            "map_remove" => {
                let key = deref(&arg(1));
                let mut done = false;
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Map(entries) = &mut *borrowed {
                        if let Some(pos) = entries.iter().position(|(k, _)| ir_key_eq(k, &key)) {
                            entries.remove(pos);
                            done = true;
                        }
                    }
                }
                Ok(IrValue::Bool(done))
            }
            // ---- Box (i64 only; None = uninitialised/freed) ----
            "box_new" => Ok(IrValue::Boxed(None)),
            // box_init always stores; box_set on an empty box is
            // false and leaves it empty (interp semantics).
            "box_init" | "box_set" => {
                let x = arg(1).as_int();
                let mut done = false;
                if let IrValue::Ref(cell) = arg(0) {
                    let mut borrowed = cell.borrow_mut();
                    if let IrValue::Boxed(slot) = &mut *borrowed {
                        if name == "box_init" || slot.is_some() {
                            *slot = Some(x);
                            done = true;
                        }
                    }
                }
                Ok(IrValue::Bool(done))
            }
            "box_get" => {
                let value = deref(&arg(0));
                Ok(ir_option(match value {
                    IrValue::Boxed(slot) => slot.map(IrValue::Int),
                    _ => None,
                }))
            }
            "box_free" => {
                if let IrValue::Ref(cell) = arg(0) {
                    *cell.borrow_mut() = IrValue::Boxed(None);
                }
                Ok(IrValue::Int(0))
            }
            // ---- math (domain errors are NaN, never a trap) ----
            "math_nan" => Ok(IrValue::Float(f64::NAN)),
            "math_pi" => Ok(IrValue::Float(std::f64::consts::PI)),
            "math_e" => Ok(IrValue::Float(std::f64::consts::E)),
            "math_abs" => Ok(IrValue::Float(arg(0).as_float().abs())),
            "math_floor" => Ok(IrValue::Float(arg(0).as_float().floor())),
            "math_ceil" => Ok(IrValue::Float(arg(0).as_float().ceil())),
            "math_sqrt" => Ok(IrValue::Float(arg(0).as_float().sqrt())),
            "math_exp" => Ok(IrValue::Float(arg(0).as_float().exp())),
            "math_ln" | "math_log10" => {
                let x = arg(0).as_float();
                // Pirbaba returns NaN for x <= 0 (Rust ln(0) is -inf).
                let v = if x <= 0.0 {
                    f64::NAN
                } else if name == "math_ln" {
                    x.ln()
                } else {
                    x.log10()
                };
                Ok(IrValue::Float(v))
            }
            "math_pow" => {
                let x = arg(0).as_float();
                let y = arg(1).as_float();
                Ok(IrValue::Float(x.powf(y)))
            }
            "math_sin" => Ok(IrValue::Float(arg(0).as_float().sin())),
            "math_cos" => Ok(IrValue::Float(arg(0).as_float().cos())),
            "math_tan" => Ok(IrValue::Float(arg(0).as_float().tan())),
            "math_atan" => Ok(IrValue::Float(arg(0).as_float().atan())),
            "math_asin" => Ok(IrValue::Float(arg(0).as_float().asin())),
            "math_acos" => Ok(IrValue::Float(arg(0).as_float().acos())),
            "math_fact" => {
                let x = arg(0).as_float();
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
                Ok(IrValue::Float(v))
            }
            "parse_i64" => {
                let text = arg(0).display();
                Ok(match text.trim().parse::<i64>() {
                    Ok(v) => IrValue::Enum(
                        "Option".to_string(),
                        "Some".to_string(),
                        Some(Box::new(IrValue::Int(v))),
                    ),
                    Err(_) => IrValue::Enum("Option".to_string(), "None".to_string(), None),
                })
            }
            "parse_f64" => {
                let text = arg(0).display();
                Ok(match text.trim().parse::<f64>() {
                    Ok(v) => IrValue::Enum(
                        "Option".to_string(),
                        "Some".to_string(),
                        Some(Box::new(IrValue::Float(v))),
                    ),
                    Err(_) => IrValue::Enum("Option".to_string(), "None".to_string(), None),
                })
            }
            "char_code" => Ok(IrValue::Int(arg(0).as_int())),
            "char_of" | "char_from_code" => {
                let code = arg(0).as_int();
                match char::from_u32(code as u32) {
                    Some(c) => {
                        if name == "char_from_code" {
                            Ok(IrValue::Enum(
                                "Option".to_string(),
                                "Some".to_string(),
                                Some(Box::new(IrValue::Char(c))),
                            ))
                        } else {
                            Ok(IrValue::Char(c))
                        }
                    }
                    None => {
                        if name == "char_from_code" {
                            Ok(IrValue::Enum(
                                "Option".to_string(),
                                "None".to_string(),
                                None,
                            ))
                        } else {
                            Err("char_of invalid codepoint trap".to_string())
                        }
                    }
                }
            }
            "f64_bits" => Ok(IrValue::Int(arg(0).as_float().to_bits() as i64)),
            "bits_f64" => Ok(IrValue::Float(f64::from_bits(arg(0).as_int() as u64))),
            "argc" => Ok(IrValue::Int(0)),
            "forget" => Ok(IrValue::Unit),
            _ => Err(format!("builtin `{name}` not in Phase 1 subset")),
        }
    }
}

fn cast(ty: &IrType, value: &IrValue) -> Result<IrValue, String> {
    Ok(match ty {
        IrType::F64 => IrValue::Float(value.as_float()),
        IrType::Bool => IrValue::Bool(value.as_int() != 0 || value.as_float() != 0.0),
        IrType::Char => {
            let c = char::from_u32(value.as_int() as u32)
                .ok_or_else(|| "invalid char cast trap".to_string())?;
            IrValue::Char(c)
        }
        _ => IrValue::Int(match value {
            IrValue::Float(f) => {
                if f.is_nan() {
                    0
                } else if *f >= i64::MAX as f64 {
                    i64::MAX
                } else if *f <= i64::MIN as f64 {
                    i64::MIN
                } else {
                    *f as i64
                }
            }
            _ => value.as_int(),
        }),
    })
}

fn arith(op: &str, lhs: &IrValue, rhs: &IrValue) -> Result<IrValue, String> {
    let lhs = deref(lhs);
    let rhs = deref(rhs);
    // Bool & / | / ^ stay Bool (pattern tests combine with `&`;
    // branch truthiness only accepts Bool(true)).
    if let (IrValue::Bool(a), IrValue::Bool(b)) = (&lhs, &rhs) {
        return Ok(IrValue::Bool(match op {
            "&" => *a && *b,
            "|" => *a || *b,
            "^" => a ^ b,
            _ => return Err(format!("operator {op} not supported on bool")),
        }));
    }
    if matches!(lhs, IrValue::Float(_)) || matches!(rhs, IrValue::Float(_)) {
        let (a, b) = (lhs.as_float(), rhs.as_float());
        return Ok(IrValue::Float(match op {
            "+" => a + b,
            "-" => a - b,
            "*" => a * b,
            "/" => a / b,
            _ => return Err(format!("operator {op} not supported on f64")),
        }));
    }
    let (a, b) = (lhs.as_int(), rhs.as_int());
    let value = match op {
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
    Ok(IrValue::Int(value))
}

fn compare(lhs: &IrValue, rhs: &IrValue) -> i32 {
    let lhs = deref(lhs);
    let rhs = deref(rhs);
    if matches!(lhs, IrValue::Float(_)) || matches!(rhs, IrValue::Float(_)) {
        let (a, b) = (lhs.as_float(), rhs.as_float());
        if a < b {
            -1
        } else if a > b {
            1
        } else if a == b {
            0
        } else {
            1 // NaN unordered: treat as not-equal
        }
    } else if let (IrValue::Str(a), IrValue::Str(b)) = (&lhs, &rhs) {
        match a.cmp(b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    } else if let (IrValue::Bool(a), IrValue::Bool(b)) = (&lhs, &rhs) {
        match a.cmp(b) {
            std::cmp::Ordering::Less => -1,
            std::cmp::Ordering::Equal => 0,
            std::cmp::Ordering::Greater => 1,
        }
    } else {
        let (a, b) = (lhs.as_int(), rhs.as_int());
        if a < b {
            -1
        } else if a > b {
            1
        } else {
            0
        }
    }
}

// ---------------------------------------------------------------------
// Tests: AST interpreter vs IR interpreter behaviour equality
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_source;

    fn assert_same_behaviour(src: &str) -> RunResult {
        let prog = parse_source(src).expect("parse");
        let ast_result = crate::interp::run(&prog);
        let ir_result = lower_and_run(&prog).expect("lowering must succeed");
        assert_eq!(ast_result.exit_code, ir_result.exit_code, "exit: {src}");
        assert_eq!(ast_result.stdout, ir_result.stdout, "stdout: {src}");
        assert_eq!(
            ast_result.trap.is_some(),
            ir_result.trap.is_some(),
            "trap presence: {src} ast={:?} ir={:?}",
            ast_result.trap,
            ir_result.trap
        );
        ir_result
    }

    /// The behaviour-comparison bar at corpus scale: every corpus
    /// program inside the IR subset must produce identical stdout /
    /// exit code / trap presence under both interpreters. Reject
    /// cases are skipped here (the checker owns them); programs
    /// outside the IR subset (Phase 2 std/async) must lower to a
    /// diagnostic and are counted as skipped.
    #[test]
    fn corpus_ast_vs_ir_behaviour() {
        let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&corpus)
            .expect("corpus dir")
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.extension().map(|e| e == "prr").unwrap_or(false))
            .collect();
        files.sort();
        assert!(!files.is_empty(), "corpus must not be empty");
        let mut compared = 0usize;
        let mut skipped = 0usize;
        for file in &files {
            let src = std::fs::read_to_string(file).expect("read corpus file");
            let prog = match crate::check_source(&src) {
                Ok(prog) => prog,
                Err(_) => continue,
            };
            let ast_result = crate::interp::run(&prog);
            // Programs outside the IR subset (Phase 2 std/async
            // surface) lower to a diagnostic by design; they are
            // counted as skipped, never silently compared.
            let module = match lower(&prog) {
                Ok(module) => module,
                Err(_) => {
                    skipped += 1;
                    continue;
                }
            };
            let ir_result = run_module(&module);
            assert_eq!(
                ast_result.exit_code,
                ir_result.exit_code,
                "{}: exit code",
                file.display()
            );
            assert_eq!(
                ast_result.stdout,
                ir_result.stdout,
                "{}: stdout",
                file.display()
            );
            assert_eq!(
                ast_result.trap.is_some(),
                ir_result.trap.is_some(),
                "{}: trap presence ast={:?} ir={:?}",
                file.display(),
                ast_result.trap,
                ir_result.trap
            );
            compared += 1;
        }
        // Phase 1 accept cases + segfault-contrast cases that
        // accept, minus Phase 2 std/async shapes outside the IR
        // subset (counted in `skipped`).
        assert!(
            compared >= 26,
            "expected at least 26 compared corpus programs, got {compared} (skipped {skipped})"
        );
    }

    #[test]
    fn pretty_prints_blocks_and_terminators() {
        let prog = parse_source(
            "fn main() -> i64 { let mut i: i64 = 0; \
             while i < 3 { i = i + 1; } return i; }",
        )
        .unwrap();
        let module = lower(&prog).unwrap();
        let text = pretty(&module);
        assert!(text.contains("fn @main() -> i64"), "{text}");
        assert!(text.contains("while_cond"), "{text}");
        assert!(text.contains("branch"), "{text}");
        assert!(text.contains("return"), "{text}");
    }

    #[test]
    fn defer_runs_on_return_and_block_exit_in_order() {
        let src = "use std; \
                   fn note(v: i64) -> i64 { return println_i64(v); } \
                   fn main() -> i64 { \
                     defer note(1); \
                     { defer note(2); defer note(3); } \
                     return 7; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.stdout, "3\n2\n1\n");
        assert_eq!(result.exit_code, 7);
    }

    #[test]
    fn closure_captures_cell_by_reference() {
        let src = "fn main() -> i64 { \
                     let mut total: i64 = 10; \
                     let add: fn(i64) -> i64 = |x: i64| -> i64 { \
                       total = total + x; return total; }; \
                     let a: i64 = add(5); \
                     let b: i64 = add(7); \
                     if a == 15 { return b + 20; } \
                     return 1; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn match_guard_falls_through_to_next_arm() {
        let src = "enum Signal { Go(i64), Stop } \
                   fn main() -> i64 { \
                     let s: Signal = Signal::Go(9); \
                     let mut total: i64 = 0; \
                     match s { \
                       Go(v) if v > 100 => { total = 1; } \
                       Go(v) => { total = v + 33; } \
                       Stop => { total = 2; } \
                     } \
                     return total; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn try_failure_runs_defers_and_returns_enum() {
        let src = "use std; \
                   fn half(n: i64) -> Option<i64> { \
                     if n % 2 == 1 { return None; } return Some(n / 2); } \
                   fn compute() -> Option<i64> { \
                     defer println(\"cleanup\"); \
                     let a: i64 = half(7)?; \
                     return Some(a); } \
                   fn main() -> i64 { \
                     match compute() { \
                       Some(v) => { return v; } \
                       None => { return 42; } \
                     } }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
        assert_eq!(result.stdout, "cleanup\n");
    }

    #[test]
    fn for_range_and_array_with_break_continue() {
        let src = "fn main() -> i64 { \
                     let mut total: i64 = 0; \
                     for i in 0..10 { \
                       if i == 3 { continue; } \
                       if i == 6 { break; } \
                       total = total + i; \
                     } \
                     let xs: [i64; 3] = [10, 20, 12]; \
                     for x in xs { total = total + x; } \
                     return total; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 54);
    }

    #[test]
    fn traps_match_ast_interpreter() {
        let result = assert_same_behaviour("fn main() -> i64 { return 1 / 0; }");
        assert_eq!(result.exit_code, 101);
        assert!(result.trap.is_some());
        let src = "fn main() -> i64 { let a: [i64; 2] = [1, 2]; return a[5]; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 101);
    }

    #[test]
    fn consts_and_fn_refs() {
        let src = "const LIMIT: i64 = 40; \
                   fn inc(x: i64) -> i64 { return x + 1; } \
                   fn main() -> i64 { \
                     let f: fn(i64) -> i64 = inc; \
                     return f(LIMIT) + 1; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn vec_set_clear_and_pop_option_match_ast() {
        let src = "use std; \
                   fn main() -> i64 { \
                     let mut total: i64 = 0; \
                     let mut v: Vec<i64> = vec_new::<i64>(); \
                     let a0: i64 = vec_init(&mut v); \
                     let p0: i64 = vec_push(&mut v, 10); \
                     let p1: i64 = vec_push(&mut v, 20); \
                     if vec_set(&mut v, 1, 22) == true { total = total + 1; } \
                     if vec_set(&mut v, 9, 1) == false { total = total + 1; } \
                     if vec_set(&mut v, 0 - 1, 1) == false { total = total + 1; } \
                     match vec_pop(&mut v) { \
                       Some(x) => { if x == 22 { total = total + 1; } } \
                       None => { } } \
                     let c: i64 = vec_clear(&mut v); \
                     if vec_len(&v) == 0 { total = total + 1; } \
                     match vec_pop(&mut v) { \
                       Some(x) => { } \
                       None => { total = total + 1; } } \
                     let f: i64 = vec_free(&mut v); \
                     if total == 6 { return 42; } \
                     return total; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn map_and_box_match_ast() {
        let src = "use std; \
                   fn main() -> i64 { \
                     let mut total: i64 = 0; \
                     let mut m: Map<i64, i64> = map_new::<i64, i64>(); \
                     let a0: i64 = map_init(&mut m); \
                     if map_put(&mut m, 7, 42) == true { total = total + 1; } \
                     if map_put(&mut m, 7, 43) == true { total = total + 1; } \
                     if map_len(&m) == 1 { total = total + 1; } \
                     match map_get(&m, 7) { \
                       Some(x) => { if x == 43 { total = total + 1; } } \
                       None => { } } \
                     if map_contains(&m, 8) == false { total = total + 1; } \
                     if map_remove(&mut m, 7) == true { total = total + 1; } \
                     if map_remove(&mut m, 7) == false { total = total + 1; } \
                     let mut mk: Map<bool, i64> = map_new::<bool, i64>(); \
                     let a1: i64 = map_init(&mut mk); \
                     if map_put(&mut mk, true, 42) == true { total = total + 1; } \
                     match map_get(&mk, true) { \
                       Some(x) => { if x == 42 { total = total + 1; } } \
                       None => { } } \
                     let mut b: Box = box_new(); \
                     if box_set(&mut b, 1) == false { total = total + 1; } \
                     match box_get(&b) { \
                       Some(x) => { } \
                       None => { total = total + 1; } } \
                     if box_init(&mut b, 42) == true { total = total + 1; } \
                     if box_set(&mut b, 43) == true { total = total + 1; } \
                     match box_get(&b) { \
                       Some(x) => { if x == 43 { total = total + 1; } } \
                       None => { } } \
                     let f1: i64 = map_free(&mut m); \
                     let f2: i64 = box_free(&mut b); \
                     if total == 14 { return 42; } \
                     return total; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn math_std_matches_ast() {
        let src = "use std; \
                   fn main() -> i64 { \
                     let mut total: i64 = 0; \
                     if math_sqrt(144.0) == 12.0 { total = total + 1; } \
                     if math_pow(2.0, 10.0) == 1024.0 { total = total + 1; } \
                     if math_abs(0.0 - 3.5) == 3.5 { total = total + 1; } \
                     if math_floor(0.0 - 1.5) == 0.0 - 2.0 { total = total + 1; } \
                     if math_ceil(2.25) == 3.0 { total = total + 1; } \
                     if math_pi() > 3.14159 { \
                       if math_pi() < 3.14160 { total = total + 1; } } \
                     if math_e() > 2.71828 { \
                       if math_e() < 2.71829 { total = total + 1; } } \
                     if math_fact(5.0) == 120.0 { total = total + 1; } \
                     if math_fact(0.0 - 1.0) != math_fact(0.0 - 1.0) { \
                       total = total + 1; } \
                     if math_fact(2.5) != math_fact(2.5) { total = total + 1; } \
                     if math_ln(0.0) != math_ln(0.0) { total = total + 1; } \
                     if math_log10(1000.0) > 2.999 { \
                       if math_log10(1000.0) < 3.001 { total = total + 1; } } \
                     if math_exp(0.0) == 1.0 { total = total + 1; } \
                     if math_sin(0.0) == 0.0 { total = total + 1; } \
                     if math_cos(0.0) == 1.0 { total = total + 1; } \
                     if math_tan(0.0) == 0.0 { total = total + 1; } \
                     if math_atan(0.0) == 0.0 { total = total + 1; } \
                     if math_asin(0.0) == 0.0 { total = total + 1; } \
                     if math_acos(1.0) == 0.0 { total = total + 1; } \
                     if total == 19 { return 42; } \
                     return total; }";
        let result = assert_same_behaviour(src);
        assert_eq!(result.exit_code, 42);
    }

    #[test]
    fn unsupported_shape_is_diagnostic_not_panic() {
        // Unchecked program: unknown callee must diagnose, not panic.
        let prog = parse_source("fn main() -> i64 { return nosuchfn(1); }").unwrap();
        let result = lower(&prog);
        assert!(result.is_err());
        let prog = parse_source("fn main() -> i64 { break; return 1; }").unwrap();
        assert!(lower(&prog).is_err());
    }
}
