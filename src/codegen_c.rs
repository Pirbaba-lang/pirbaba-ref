//! C11 code generation from the reference IR.
//!
//! Owner ruling 2026-12-22: the assembly compiler is retired and
//! this Rust compiler is the Pirbaba product, so the IR needs a
//! native backend. This module is that backend's first slice: one
//! self-contained C11 translation unit emitted from `IrModule`
//! only (never from the AST), following the sketch in
//! `docs/CODEGEN_DESIGN.md`. The IR stays the single semantics
//! bottleneck: compiled-C behaviour must agree with the IR
//! interpreter (`ir::run_module`) on stdout, exit code and trap
//! presence, which makes `run-ir` vs compiled-C another
//! behaviour-equality differential of the same shape as AST-vs-IR.
//!
//! Value model: a tagged `PrValue` mirroring `IrValue` one-to-one
//! (int / bool / float / char / string / struct / enum / array /
//! map / box / tuple / ref / closure / fn-ref / unit). Variable
//! slots hold references to heap cells (`PrCell`), exactly the
//! IR memory model, so aliasing, closure capture and `&mut self`
//! need no special casing. Struct fields, array elements and map
//! values are cells; enum payloads and tuple lanes are plain
//! values, as in `IrValue`.
//!
//! Memory: **no GC and no freeing — leak-on-exit is accepted** for
//! this slice. Every allocation lives until process exit; growth
//! is bounded in practice by the same step limit the IR
//! interpreter enforces (20,000,000 steps, mirrored in the emitted
//! runtime), and call depth is capped at 2,000 the same way.
//! Refcounting/GC is a later slice if long-running programs need
//! it; nothing here pretends otherwise.
//!
//! Semantics mirrored from the IR interpreter, including its
//! quirks, because the differential is against `run_module`:
//! checked `+ - * / %` and unary `-` trap on overflow, division
//! by zero traps, shift amounts outside `0..64` trap, bounds
//! violations trap; every trap prints its message to stderr and
//! exits 101. `print`/`eprint` (and the `println` family) all
//! write to **stdout**, exactly as the IR interpreter records
//! them; if the product later splits stderr, both sides move
//! together. Float display is `%.6f` with Rust spellings for
//! NaN/infinity. Method calls dispatch at runtime on the
//! receiver's tagged type name through the module method table
//! (exact type first, `"*"` trait-default fallback), then the
//! Phase 1 std stubs (`String::push_str`/`push`, `Vec::push`/
//! `pop`), then trap — the same order as `Exec::call_method`.
//!
//! Unsupported or malformed shapes are a `Diag` at emit time,
//! never a panic and never a silent stub: a module with no `main`,
//! references to unknown functions/consts/methods, builtins
//! outside the Phase 1 IR subset, unknown operators, dangling
//! block targets and out-of-range locals all diagnose. The
//! integrator wires this module into `lib.rs` and the CLI; this
//! file only provides [`emit_c`].

use crate::ir::{InstrKind, IrConst, IrModule, IrType, Operand, ReceiverKind, Terminator};
use crate::lexer::Diag;
use std::collections::{HashMap, HashSet};

/// Std builtins the IR interpreter implements (Phase 1 surface
/// widened with Vec/Map/Box/math, `IR_BUILTINS` in `ir.rs`, kept
/// in the same order). `CallBuiltin` names outside this set
/// are an emit-time diagnostic. The order defines the `PR_B_*`
/// codes in the emitted C; the C `switch` keys on the macro names
/// generated from this list, so the two cannot silently drift.
const BUILTINS: &[&str] = &[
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

/// Binary operators the IR interpreter implements (`arith` +
/// comparisons in `ir.rs`), mapped to the emitted runtime codes.
const BINARY_OPS: &[(&str, &str)] = &[
    ("+", "PR_OP_ADD"),
    ("-", "PR_OP_SUB"),
    ("*", "PR_OP_MUL"),
    ("/", "PR_OP_DIV"),
    ("%", "PR_OP_REM"),
    ("&", "PR_OP_AND"),
    ("|", "PR_OP_OR"),
    ("^", "PR_OP_XOR"),
    ("<<", "PR_OP_SHL"),
    (">>", "PR_OP_SHR"),
    ("==", "PR_OP_EQ"),
    ("!=", "PR_OP_NE"),
    ("<", "PR_OP_LT"),
    ("<=", "PR_OP_LE"),
    (">", "PR_OP_GT"),
    (">=", "PR_OP_GE"),
];

fn diag(msg: String) -> Diag {
    Diag::new(0, 0, msg)
}

/// Quote `s` as a C string literal. Bytes outside printable ASCII
/// (and `?`, to stay clear of trigraphs) become 3-digit octal
/// escapes, so Bangla names/messages survive byte-exactly and an
/// escape can never swallow a following digit.
fn c_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for &b in s.as_bytes() {
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e if b != b'?' => out.push(b as char),
            _ => out.push_str(&format!("\\{b:03o}")),
        }
    }
    out.push('"');
    out
}

fn c_i64(v: i64) -> String {
    if v == i64::MIN {
        "INT64_MIN".to_string()
    } else {
        v.to_string()
    }
}

fn c_f64(v: f64) -> String {
    if v.is_nan() {
        "NAN".to_string()
    } else if v == f64::INFINITY {
        "INFINITY".to_string()
    } else if v == f64::NEG_INFINITY {
        "(-INFINITY)".to_string()
    } else {
        // 18 significant digits always round-trip an f64.
        format!("{v:.17e}")
    }
}

/// Sanitise a Pirbaba name for a C comment (names may be Bangla;
/// a hand-built module could contain `*/`, which must not break
/// out of the comment).
fn comment_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | ':' | '$' | '-' | ' ') {
                c
            } else {
                '?'
            }
        })
        .collect()
}

fn operand_expr(operand: &Operand) -> String {
    match operand {
        Operand::Local(id) => format!("v{id}"),
        Operand::Const(c) => match c {
            IrConst::Int(v) => format!("pr_int({})", c_i64(*v)),
            IrConst::Float(v) => format!("pr_float({})", c_f64(*v)),
            IrConst::Bool(v) => format!("pr_bool({})", if *v { 1 } else { 0 }),
            IrConst::Char(ch) => format!("pr_char({})", *ch as u32),
            IrConst::Str(s) => format!("pr_str_lit({}, {})", c_str(s), s.len()),
            IrConst::Unit => "pr_unit()".to_string(),
        },
    }
}

/// Argument array expression plus its length. Compound literals
/// have automatic storage at block scope; callees copy what they
/// keep, so nothing dangles.
fn args_expr(args: &[Operand]) -> (String, usize) {
    if args.is_empty() {
        ("NULL".to_string(), 0)
    } else {
        let inner: Vec<String> = args.iter().map(operand_expr).collect();
        (format!("(PrValue[]){{{}}}", inner.join(", ")), args.len())
    }
}

struct Emitter {
    fn_index: HashMap<String, usize>,
    const_index: HashMap<String, usize>,
}

impl Emitter {
    fn instr_expr(&self, kind: &InstrKind) -> String {
        match kind {
            InstrKind::Alloc(_) => "pr_ref(pr_cell_new(pr_unit()))".to_string(),
            InstrKind::Load(place) => format!("pr_deref({})", operand_expr(place)),
            InstrKind::Store {
                place,
                value,
                through_ref,
            } => format!(
                "pr_store({}, {}, {})",
                operand_expr(place),
                operand_expr(value),
                if *through_ref { 1 } else { 0 }
            ),
            InstrKind::GlobalRef(name) => {
                let idx = self.const_index.get(name).copied().unwrap_or(0);
                format!("pr_global_ref({idx}, {})", c_str(name))
            }
            InstrKind::Copy(value) => operand_expr(value),
            InstrKind::Binary { op, lhs, rhs } => {
                let code = BINARY_OPS
                    .iter()
                    .find(|(name, _)| *name == op.as_str())
                    .map(|(_, code)| *code)
                    .unwrap_or("PR_OP_ADD");
                format!(
                    "pr_binary({code}, {}, {})",
                    operand_expr(lhs),
                    operand_expr(rhs)
                )
            }
            InstrKind::Unary { op, arg } => match op.as_str() {
                "-" => format!("pr_neg({})", operand_expr(arg)),
                "!" => format!("pr_bool(!pr_truthy({}))", operand_expr(arg)),
                // "truthy" (validated); anything else diagnosed earlier.
                _ => format!("pr_bool(pr_truthy({}))", operand_expr(arg)),
            },
            InstrKind::Cast { ty, arg } => {
                let kind = match ty {
                    IrType::F64 => "PR_CAST_FLOAT",
                    IrType::Bool => "PR_CAST_BOOL",
                    IrType::Char => "PR_CAST_CHAR",
                    _ => "PR_CAST_INT",
                };
                format!("pr_cast({kind}, {})", operand_expr(arg))
            }
            InstrKind::CallDirect { func, args } => {
                let idx = self.fn_index.get(func).copied().unwrap_or(0);
                let (argv, argc) = args_expr(args);
                format!("pr_call_fn({idx}, {argv}, {argc}, NULL, 0)")
            }
            InstrKind::CallBuiltin { name, args } => {
                let (argv, argc) = args_expr(args);
                format!(
                    "pr_builtin(PR_B_{}, {argv}, {argc})",
                    name.to_ascii_uppercase()
                )
            }
            InstrKind::CallValue { callee, args } => {
                let (argv, argc) = args_expr(args);
                format!("pr_call_value({}, {argv}, {argc})", operand_expr(callee))
            }
            InstrKind::CallMethod {
                name,
                recv_place,
                recv,
                args,
            } => {
                let (argv, argc) = args_expr(args);
                format!(
                    "pr_call_method({}, {}, {}, {argv}, {argc})",
                    c_str(name),
                    operand_expr(recv_place),
                    operand_expr(recv)
                )
            }
            InstrKind::MakeStruct { name, fields } => {
                if fields.is_empty() {
                    format!("pr_make_struct({}, 0, NULL, NULL)", c_str(name))
                } else {
                    let names: Vec<String> = fields.iter().map(|(n, _)| c_str(n)).collect();
                    let values: Vec<String> = fields.iter().map(|(_, v)| operand_expr(v)).collect();
                    format!(
                        "pr_make_struct({}, {}, (const char *[]){{{}}}, (PrValue[]){{{}}})",
                        c_str(name),
                        fields.len(),
                        names.join(", "),
                        values.join(", ")
                    )
                }
            }
            InstrKind::MakeEnum {
                enum_name,
                variant,
                payload,
            } => match payload {
                Some(p) => format!(
                    "pr_make_enum({}, {}, {}, 1)",
                    c_str(enum_name),
                    c_str(variant),
                    operand_expr(p)
                ),
                None => format!(
                    "pr_make_enum({}, {}, pr_unit(), 0)",
                    c_str(enum_name),
                    c_str(variant)
                ),
            },
            InstrKind::MakeArray(elems) => {
                let (argv, argc) = args_expr(elems);
                format!("pr_make_array({argv}, {argc})")
            }
            InstrKind::ArrayRepeat { value, count } => format!(
                "pr_array_repeat({}, {})",
                operand_expr(value),
                c_i64(*count)
            ),
            InstrKind::MakeTuple(elems) => {
                let (argv, argc) = args_expr(elems);
                format!("pr_make_tuple({argv}, {argc})")
            }
            InstrKind::MakeRange {
                start,
                end,
                inclusive,
            } => format!(
                "pr_make_range({}, {}, {})",
                operand_expr(start),
                operand_expr(end),
                if *inclusive { 1 } else { 0 }
            ),
            InstrKind::MakeClosure { func, captures } => {
                let idx = self.fn_index.get(func).copied().unwrap_or(0);
                let (argv, argc) = args_expr(captures);
                format!("pr_make_closure({idx}, {argv}, {argc})")
            }
            InstrKind::MakeFnRef(name) => {
                let idx = self.fn_index.get(name).copied().unwrap_or(0);
                format!("pr_fnref({idx})")
            }
            InstrKind::FieldRef { base, field } => {
                format!("pr_field_ref({}, {})", operand_expr(base), c_str(field))
            }
            InstrKind::IndexRef { base, index } => format!(
                "pr_index_ref({}, {})",
                operand_expr(base),
                operand_expr(index)
            ),
            InstrKind::IndexValue { base, index } => format!(
                "pr_index_value({}, {})",
                operand_expr(base),
                operand_expr(index)
            ),
            InstrKind::Len(value) => format!("pr_len({})", operand_expr(value)),
            InstrKind::SnapshotArray(value) => {
                format!("pr_snapshot({})", operand_expr(value))
            }
            InstrKind::IsEnum(value) => format!("pr_is_enum({})", operand_expr(value)),
            InstrKind::IsVariant { value, variant } => {
                format!("pr_is_variant({}, {})", operand_expr(value), c_str(variant))
            }
            InstrKind::EnumPayload(value) => {
                format!("pr_enum_payload({})", operand_expr(value))
            }
            InstrKind::TupleElem { value, index } => {
                format!("pr_tuple_elem({}, {index})", operand_expr(value))
            }
            InstrKind::NormalizeTry(value) => {
                format!("pr_normalize_try({})", operand_expr(value))
            }
        }
    }

    fn emit_fn(&self, out: &mut String, index: usize, func: &crate::ir::IrFunction) {
        out.push_str(&format!(
            "\n/* @{} */\nstatic PrValue pr_fn_{index}(PrValue *args, int64_t nargs, PrCell **caps, int64_t ncaps) {{\n",
            comment_name(&func.name)
        ));
        out.push_str("    (void)nargs; (void)ncaps;\n");
        for local in 0..func.locals.len() {
            out.push_str(&format!("    PrValue v{local} = pr_unit();\n"));
        }
        // Captured cells first, then arguments, mirroring
        // `Exec::call_inner` slot pre-fill. Short arg/capture
        // lists leave the remaining slots unit, as there.
        for (i, local) in func.capture_locals.iter().enumerate() {
            out.push_str(&format!(
                "    if ({i} < ncaps) v{local} = pr_ref(caps[{i}]);\n"
            ));
        }
        for (i, local) in func.arg_locals.iter().enumerate() {
            out.push_str(&format!("    if ({i} < nargs) v{local} = args[{i}];\n"));
        }
        out.push_str(&format!("    goto bb{};\n", func.entry));
        for block in &func.blocks {
            out.push_str(&format!("bb{}:;\n", block.id));
            // Step accounting: one per block plus one per
            // instruction, as in the IR interpreter.
            out.push_str(&format!(
                "    pr_steps += {}; if (pr_steps > 20000000) pr_trap(\"step limit exceeded (possible infinite loop)\");\n",
                block.instrs.len() + 1
            ));
            for instr in &block.instrs {
                let expr = self.instr_expr(&instr.kind);
                match instr.dest {
                    Some(dest) => out.push_str(&format!("    v{dest} = {expr};\n")),
                    None => out.push_str(&format!("    (void)({expr});\n")),
                }
            }
            match &block.term {
                Terminator::Goto(next) => {
                    out.push_str(&format!("    goto bb{next};\n"));
                }
                Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                } => {
                    out.push_str(&format!(
                        "    if (pr_truthy({})) goto bb{then_block}; else goto bb{else_block};\n",
                        operand_expr(cond)
                    ));
                }
                Terminator::Return(value) => match value {
                    Some(operand) => {
                        out.push_str(&format!("    return {};\n", operand_expr(operand)));
                    }
                    None => out.push_str("    return pr_unit();\n"),
                },
                Terminator::Trap(msg) => {
                    out.push_str(&format!("    pr_trap({}); return pr_unit();\n", c_str(msg)));
                }
            }
        }
        out.push_str("}\n");
    }
}

/// Validate the module shape the emitter relies on. Collects every
/// problem instead of stopping at the first, like lowering does.
fn validate(module: &IrModule, emitter: &Emitter, errors: &mut Vec<Diag>) {
    if !emitter.fn_index.contains_key("main") {
        errors.push(diag(
            "codegen_c: no `main` function in module (empty or library-only module cannot emit a program)"
                .to_string(),
        ));
    }
    for (name, init) in &module.consts {
        if !emitter.fn_index.contains_key(init) {
            errors.push(diag(format!(
                "codegen_c: const `{name}` initializer `{init}` is not a function in the module"
            )));
        }
    }
    for ((type_name, method), mangled) in &module.methods {
        if !emitter.fn_index.contains_key(mangled) {
            errors.push(diag(format!(
                "codegen_c: method `{type_name}::{method}` target `{mangled}` is not a function in the module"
            )));
        }
    }
    for func in &module.functions {
        let nlocals = func.locals.len();
        let check_operand = |operand: &Operand, errors: &mut Vec<Diag>| {
            if let Operand::Local(id) = operand {
                if *id as usize >= nlocals {
                    errors.push(diag(format!(
                        "codegen_c: @{} uses local %{id} but declares {nlocals} locals",
                        func.name
                    )));
                }
            }
        };
        for local in func.capture_locals.iter().chain(func.arg_locals.iter()) {
            if *local as usize >= nlocals {
                errors.push(diag(format!(
                    "codegen_c: @{} pre-fills local %{local} but declares {nlocals} locals",
                    func.name
                )));
            }
        }
        if func.blocks.is_empty() {
            errors.push(diag(format!(
                "codegen_c: @{} has no basic blocks",
                func.name
            )));
            continue;
        }
        let mut block_ids: HashSet<u32> = HashSet::new();
        for block in &func.blocks {
            if !block_ids.insert(block.id) {
                errors.push(diag(format!(
                    "codegen_c: @{} has duplicate block bb{}",
                    func.name, block.id
                )));
            }
        }
        if !block_ids.contains(&func.entry) {
            errors.push(diag(format!(
                "codegen_c: @{} entry bb{} does not exist",
                func.name, func.entry
            )));
        }
        for block in &func.blocks {
            for instr in &block.instrs {
                if let Some(dest) = instr.dest {
                    if dest as usize >= nlocals {
                        errors.push(diag(format!(
                            "codegen_c: @{} writes local %{dest} but declares {nlocals} locals",
                            func.name
                        )));
                    }
                }
                validate_instr(func, &instr.kind, emitter, &check_operand, errors);
            }
            match &block.term {
                Terminator::Goto(next) => {
                    if !block_ids.contains(next) {
                        errors.push(diag(format!(
                            "codegen_c: @{} jumps to missing bb{next}",
                            func.name
                        )));
                    }
                }
                Terminator::Branch {
                    cond,
                    then_block,
                    else_block,
                } => {
                    check_operand(cond, errors);
                    for target in [then_block, else_block] {
                        if !block_ids.contains(target) {
                            errors.push(diag(format!(
                                "codegen_c: @{} branches to missing bb{target}",
                                func.name
                            )));
                        }
                    }
                }
                Terminator::Return(value) => {
                    if let Some(operand) = value {
                        check_operand(operand, errors);
                    }
                }
                Terminator::Trap(_) => {}
            }
        }
    }
}

fn validate_instr(
    func: &crate::ir::IrFunction,
    kind: &InstrKind,
    emitter: &Emitter,
    check_operand: &dyn Fn(&Operand, &mut Vec<Diag>),
    errors: &mut Vec<Diag>,
) {
    let check_all = |operands: &[Operand], errors: &mut Vec<Diag>| {
        for operand in operands {
            check_operand(operand, errors);
        }
    };
    let check_fn = |name: &str, what: &str, errors: &mut Vec<Diag>| {
        if !emitter.fn_index.contains_key(name) {
            errors.push(diag(format!(
                "codegen_c: @{} {what} unknown function `{name}`",
                func.name
            )));
        }
    };
    match kind {
        InstrKind::Alloc(_) => {}
        InstrKind::Load(place) | InstrKind::Copy(place) => check_operand(place, errors),
        InstrKind::Store { place, value, .. } => {
            check_operand(place, errors);
            check_operand(value, errors);
        }
        InstrKind::GlobalRef(name) => {
            if !emitter.const_index.contains_key(name) {
                errors.push(diag(format!(
                    "codegen_c: @{} references unknown const `{name}`",
                    func.name
                )));
            }
        }
        InstrKind::Binary { op, lhs, rhs } => {
            if !BINARY_OPS.iter().any(|(name, _)| *name == op.as_str()) {
                errors.push(diag(format!(
                    "codegen_c: @{} uses unknown binary operator `{op}`",
                    func.name
                )));
            }
            check_operand(lhs, errors);
            check_operand(rhs, errors);
        }
        InstrKind::Unary { op, arg } => {
            if !matches!(op.as_str(), "-" | "!" | "truthy") {
                errors.push(diag(format!(
                    "codegen_c: @{} uses unknown unary operator `{op}`",
                    func.name
                )));
            }
            check_operand(arg, errors);
        }
        InstrKind::Cast { arg, .. } => check_operand(arg, errors),
        InstrKind::CallDirect { func: callee, args } => {
            check_fn(callee, "calls", errors);
            check_all(args, errors);
        }
        InstrKind::CallBuiltin { name, args } => {
            if !BUILTINS.contains(&name.as_str()) {
                errors.push(diag(format!(
                    "codegen_c: @{} calls builtin `{name}` outside the Phase 1 IR subset",
                    func.name
                )));
            }
            check_all(args, errors);
        }
        InstrKind::CallValue { callee, args } => {
            check_operand(callee, errors);
            check_all(args, errors);
        }
        InstrKind::CallMethod {
            recv_place,
            recv,
            args,
            ..
        } => {
            check_operand(recv_place, errors);
            check_operand(recv, errors);
            check_all(args, errors);
        }
        InstrKind::MakeStruct { fields, .. } => {
            for (_, value) in fields {
                check_operand(value, errors);
            }
        }
        InstrKind::MakeEnum { payload, .. } => {
            if let Some(payload) = payload {
                check_operand(payload, errors);
            }
        }
        InstrKind::MakeArray(elems) | InstrKind::MakeTuple(elems) => check_all(elems, errors),
        InstrKind::ArrayRepeat { value, .. } => check_operand(value, errors),
        InstrKind::MakeRange { start, end, .. } => {
            check_operand(start, errors);
            check_operand(end, errors);
        }
        InstrKind::MakeClosure {
            func: callee,
            captures,
        } => {
            check_fn(callee, "closes over", errors);
            check_all(captures, errors);
        }
        InstrKind::MakeFnRef(name) => check_fn(name, "references", errors),
        InstrKind::FieldRef { base, .. } => check_operand(base, errors),
        InstrKind::IndexRef { base, index } | InstrKind::IndexValue { base, index } => {
            check_operand(base, errors);
            check_operand(index, errors);
        }
        InstrKind::Len(value)
        | InstrKind::SnapshotArray(value)
        | InstrKind::IsEnum(value)
        | InstrKind::EnumPayload(value)
        | InstrKind::NormalizeTry(value) => check_operand(value, errors),
        InstrKind::IsVariant { value, .. } => check_operand(value, errors),
        InstrKind::TupleElem { value, .. } => check_operand(value, errors),
    }
}

/// Emit one self-contained C11 translation unit for `module`.
///
/// The emitted program runs const initializers in source order,
/// calls the Pirbaba `main`, and returns its integer value as the
/// process exit code (truncated by the OS, as with the product
/// binary). Traps exit 101. See the module docs for the value
/// model, the leak-on-exit memory policy and the exact semantics
/// mirrored from the IR interpreter.
///
/// Errors (never panics, never silent stubs) when the module has
/// no `main`, references unknown functions/consts/methods, calls
/// a builtin outside the Phase 1 IR subset, uses an unknown
/// operator, or is structurally malformed (dangling blocks,
/// out-of-range locals, duplicate function/const names).
pub fn emit_c(module: &IrModule) -> Result<String, Vec<Diag>> {
    let mut errors: Vec<Diag> = Vec::new();
    let mut fn_index: HashMap<String, usize> = HashMap::new();
    for (i, func) in module.functions.iter().enumerate() {
        if fn_index.insert(func.name.clone(), i).is_some() {
            errors.push(diag(format!(
                "codegen_c: duplicate function `{}` in module",
                func.name
            )));
        }
    }
    let mut const_index: HashMap<String, usize> = HashMap::new();
    for (i, (name, _)) in module.consts.iter().enumerate() {
        if const_index.insert(name.clone(), i).is_some() {
            errors.push(diag(format!(
                "codegen_c: duplicate const `{name}` in module"
            )));
        }
    }
    let emitter = Emitter {
        fn_index,
        const_index,
    };
    validate(module, &emitter, &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }

    let mut out = String::new();
    out.push_str(
        "/* Generated by pirbaba-ref codegen_c from the reference IR.\n\
         * C11, libc only. Tagged PrValue runtime mirroring IrValue;\n\
         * heap cells for variables/fields/elements; leak-on-exit\n\
         * (no GC, no freeing) bounded by the IR step limit.\n\
         * Traps print to stderr and exit 101. */\n",
    );
    for (i, name) in BUILTINS.iter().enumerate() {
        out.push_str(&format!("#define PR_B_{} {i}\n", name.to_ascii_uppercase()));
    }
    out.push_str(RUNTIME);

    // Forward declarations so the dispatch tables below can name
    // every function regardless of definition order.
    for i in 0..module.functions.len() {
        out.push_str(&format!(
            "static PrValue pr_fn_{i}(PrValue *args, int64_t nargs, PrCell **caps, int64_t ncaps);\n"
        ));
    }
    let nglobals = module.consts.len().max(1);
    out.push_str(&format!("static PrCell *pr_globals[{nglobals}];\n"));

    for (i, func) in module.functions.iter().enumerate() {
        emitter.emit_fn(&mut out, i, func);
    }

    out.push_str("\nstatic PrFn pr_fns[] = {");
    for i in 0..module.functions.len() {
        out.push_str(&format!(" pr_fn_{i},"));
    }
    out.push_str(" };\n");
    out.push_str(&format!(
        "#define PR_NFNS {}\n#define PR_NGLOBALS {}\n",
        module.functions.len(),
        module.consts.len()
    ));

    out.push_str("static const PrMethod pr_methods[] = {\n");
    if module.methods.is_empty() {
        out.push_str("    { NULL, NULL, 0, 0 },\n");
    }
    for ((type_name, method), mangled) in &module.methods {
        let idx = emitter.fn_index.get(mangled).copied().unwrap_or(0);
        let receiver = match module
            .functions
            .get(idx)
            .map(|f| f.receiver)
            .unwrap_or(ReceiverKind::None)
        {
            ReceiverKind::None => 0,
            ReceiverKind::Ref => 1,
            ReceiverKind::Value => 2,
        };
        out.push_str(&format!(
            "    {{ {}, {}, {idx}, {receiver} }},\n",
            c_str(type_name),
            c_str(method)
        ));
    }
    out.push_str("};\n");
    out.push_str(&format!("#define PR_NMETHODS {}\n", module.methods.len()));
    out.push_str(DISPATCH);

    // Entry: const initializers in source order, then Pirbaba
    // main; its integer value is the exit code.
    out.push_str("\nint main(void) {\n");
    for (i, (_, init)) in module.consts.iter().enumerate() {
        let idx = emitter.fn_index.get(init).copied().unwrap_or(0);
        out.push_str(&format!(
            "    pr_globals[{i}] = pr_cell_new(pr_call_fn({idx}, NULL, 0, NULL, 0));\n"
        ));
    }
    let main_idx = emitter.fn_index.get("main").copied().unwrap_or(0);
    out.push_str(&format!(
        "    PrValue pr_result = pr_call_fn({main_idx}, NULL, 0, NULL, 0);\n"
    ));
    out.push_str("    fflush(stdout);\n    return (int)pr_as_int(pr_result);\n}\n");
    Ok(out)
}

/// The emitted C runtime: tagged values, display, checked
/// arithmetic, accessors and the Phase 1 builtin set. Function /
/// method / global dispatchers live in [`DISPATCH`] because they
/// need the per-module tables emitted after the user functions.
const RUNTIME: &str = r##"
#include <stdint.h>
#include <stddef.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdarg.h>
#include <math.h>

enum {
    PR_INT, PR_BOOL, PR_FLOAT, PR_CHAR, PR_STR, PR_STRUCT, PR_ENUM,
    PR_ARRAY, PR_MAP, PR_BOX, PR_TUPLE, PR_REF, PR_CLOSURE, PR_FNREF,
    PR_UNIT
};
enum {
    PR_OP_ADD, PR_OP_SUB, PR_OP_MUL, PR_OP_DIV, PR_OP_REM, PR_OP_AND,
    PR_OP_OR, PR_OP_XOR, PR_OP_SHL, PR_OP_SHR, PR_OP_EQ, PR_OP_NE,
    PR_OP_LT, PR_OP_LE, PR_OP_GT, PR_OP_GE
};
enum { PR_CAST_INT, PR_CAST_FLOAT, PR_CAST_BOOL, PR_CAST_CHAR };

typedef struct PrCell PrCell;
typedef struct PrValue PrValue;
typedef struct { char *data; int64_t len; } PrStr;
struct PrValue {
    int tag;
    union {
        int64_t i;          /* PR_INT, PR_BOOL (0/1), PR_CHAR (codepoint) */
        double f;           /* PR_FLOAT */
        PrStr s;            /* PR_STR (byte string, may contain NUL) */
        struct PrStruct *st;
        struct PrEnum *en;
        struct PrArray *ar;
        struct PrMap *mp;
        struct PrBox *bx;
        struct PrTuple *tu;
        PrCell *ref;        /* PR_REF */
        struct PrClosure *cl;
        int64_t fn;         /* PR_FNREF: index into pr_fns */
    } u;
};
struct PrCell { PrValue v; };
typedef struct PrStruct {
    const char *name; int64_t n; const char **fields; PrCell **cells;
} PrStruct;
typedef struct PrEnum {
    const char *enum_name; const char *variant; PrValue *payload; /* NULL: none */
} PrEnum;
typedef struct PrArray { PrCell **elems; int64_t len; int64_t cap; } PrArray;
/* Map<K, V>: insertion-ordered parallel key/value arrays; values
   are cells, as in IrValue::Map. Keys are scalar (int/bool/char). */
typedef struct PrMap {
    PrValue *keys; PrCell **vals; int64_t len; int64_t cap;
} PrMap;
/* Box: i64 only; has == 0 is uninitialised/freed. */
typedef struct PrBox { int has; int64_t v; } PrBox;
typedef struct PrTuple { PrValue *elems; int64_t len; } PrTuple;
typedef struct PrClosure { int64_t fn; PrCell **caps; int64_t ncaps; } PrClosure;
typedef PrValue (*PrFn)(PrValue *args, int64_t nargs, PrCell **caps, int64_t ncaps);
typedef struct {
    const char *type_name; const char *method; int64_t fn; int receiver;
} PrMethod;

static int64_t pr_steps = 0;

static void pr_trap(const char *msg) {
    fflush(stdout);
    fprintf(stderr, "%s\n", msg);
    exit(101);
}
static void pr_trapf(const char *fmt, ...) {
    char buf[1024];
    va_list ap;
    va_start(ap, fmt);
    vsnprintf(buf, sizeof(buf), fmt, ap);
    va_end(ap);
    pr_trap(buf);
}
static void *pr_alloc(size_t size) {
    void *p = malloc(size == 0 ? 1 : size);
    if (p == NULL) pr_trap("out of memory");
    return p;
}
static void *pr_realloc(void *ptr, size_t size) {
    void *p = realloc(ptr, size == 0 ? 1 : size);
    if (p == NULL) pr_trap("out of memory");
    return p;
}

/* Defined after the per-module tables, below. */
static PrValue pr_call_fn(int64_t idx, PrValue *args, int64_t nargs,
                          PrCell **caps, int64_t ncaps);
static PrValue pr_call_method(const char *name, PrValue recv_place,
                              PrValue recv, PrValue *args, int64_t nargs);
static PrValue pr_global_ref(int64_t idx, const char *name);

static PrValue pr_int(int64_t v) { PrValue r; r.tag = PR_INT; r.u.i = v; return r; }
static PrValue pr_bool(int v) { PrValue r; r.tag = PR_BOOL; r.u.i = v ? 1 : 0; return r; }
static PrValue pr_float(double v) { PrValue r; r.tag = PR_FLOAT; r.u.f = v; return r; }
static PrValue pr_char(int64_t v) { PrValue r; r.tag = PR_CHAR; r.u.i = v; return r; }
static PrValue pr_unit(void) { PrValue r; r.tag = PR_UNIT; r.u.i = 0; return r; }
static PrValue pr_ref(PrCell *cell) { PrValue r; r.tag = PR_REF; r.u.ref = cell; return r; }
static PrValue pr_fnref(int64_t fn) { PrValue r; r.tag = PR_FNREF; r.u.fn = fn; return r; }
static PrCell *pr_cell_new(PrValue v) {
    PrCell *cell = (PrCell *)pr_alloc(sizeof(PrCell));
    cell->v = v;
    return cell;
}
static PrValue pr_str_lit(const char *data, int64_t len) {
    PrValue r;
    r.tag = PR_STR;
    r.u.s.len = len;
    r.u.s.data = (char *)pr_alloc((size_t)len + 1);
    if (len > 0) memcpy(r.u.s.data, data, (size_t)len);
    r.u.s.data[len] = '\0';
    return r;
}

static PrValue pr_deref(PrValue v) {
    return v.tag == PR_REF ? v.u.ref->v : v;
}
static int pr_truthy(PrValue v) {
    return v.tag == PR_BOOL && v.u.i != 0;
}
static int64_t pr_as_int(PrValue v) {
    switch (v.tag) {
        case PR_INT: case PR_BOOL: case PR_CHAR: return v.u.i;
        case PR_REF: return pr_as_int(v.u.ref->v);
        default: return 0;
    }
}
static double pr_as_float(PrValue v) {
    switch (v.tag) {
        case PR_FLOAT: return v.u.f;
        case PR_INT: return (double)v.u.i;
        case PR_REF: return pr_as_float(v.u.ref->v);
        default: return 0.0;
    }
}

/* ---- display (mirrors IrValue::display) ---- */
typedef struct { char *data; int64_t len; int64_t cap; } PrBuf;
static void pr_buf_append(PrBuf *buf, const char *data, int64_t len) {
    if (len <= 0) return;
    if (buf->len + len + 1 > buf->cap) {
        int64_t cap = buf->cap == 0 ? 64 : buf->cap;
        while (cap < buf->len + len + 1) cap *= 2;
        buf->data = (char *)pr_realloc(buf->data, (size_t)cap);
        buf->cap = cap;
    }
    memcpy(buf->data + buf->len, data, (size_t)len);
    buf->len += len;
    buf->data[buf->len] = '\0';
}
static void pr_buf_cstr(PrBuf *buf, const char *s) {
    pr_buf_append(buf, s, (int64_t)strlen(s));
}
static void pr_buf_utf8(PrBuf *buf, int64_t cp) {
    char tmp[4];
    uint32_t c = (uint32_t)cp;
    if (cp < 0 || c > 0x10FFFFu || (c >= 0xD800u && c <= 0xDFFFu)) {
        pr_buf_append(buf, "\xef\xbf\xbd", 3); /* U+FFFD */
    } else if (c < 0x80u) {
        tmp[0] = (char)c;
        pr_buf_append(buf, tmp, 1);
    } else if (c < 0x800u) {
        tmp[0] = (char)(0xC0u | (c >> 6));
        tmp[1] = (char)(0x80u | (c & 0x3Fu));
        pr_buf_append(buf, tmp, 2);
    } else if (c < 0x10000u) {
        tmp[0] = (char)(0xE0u | (c >> 12));
        tmp[1] = (char)(0x80u | ((c >> 6) & 0x3Fu));
        tmp[2] = (char)(0x80u | (c & 0x3Fu));
        pr_buf_append(buf, tmp, 3);
    } else {
        tmp[0] = (char)(0xF0u | (c >> 18));
        tmp[1] = (char)(0x80u | ((c >> 12) & 0x3Fu));
        tmp[2] = (char)(0x80u | ((c >> 6) & 0x3Fu));
        tmp[3] = (char)(0x80u | (c & 0x3Fu));
        pr_buf_append(buf, tmp, 4);
    }
}
static void pr_display_buf(PrBuf *buf, PrValue v) {
    char tmp[512];
    int64_t i;
    switch (v.tag) {
        case PR_INT:
            snprintf(tmp, sizeof(tmp), "%lld", (long long)v.u.i);
            pr_buf_cstr(buf, tmp);
            break;
        case PR_BOOL:
            pr_buf_cstr(buf, v.u.i != 0 ? "true" : "false");
            break;
        case PR_FLOAT:
            if (isnan(v.u.f)) pr_buf_cstr(buf, "NaN");
            else if (isinf(v.u.f)) pr_buf_cstr(buf, v.u.f < 0 ? "-inf" : "inf");
            else {
                snprintf(tmp, sizeof(tmp), "%.6f", v.u.f);
                pr_buf_cstr(buf, tmp);
            }
            break;
        case PR_CHAR:
            pr_buf_utf8(buf, v.u.i);
            break;
        case PR_STR:
            pr_buf_append(buf, v.u.s.data, v.u.s.len);
            break;
        case PR_REF:
            pr_display_buf(buf, v.u.ref->v);
            break;
        case PR_STRUCT:
            pr_buf_cstr(buf, v.u.st->name);
            pr_buf_cstr(buf, " { ");
            for (i = 0; i < v.u.st->n; i++) {
                if (i > 0) pr_buf_cstr(buf, ", ");
                pr_buf_cstr(buf, v.u.st->fields[i]);
                pr_buf_cstr(buf, ": ");
                pr_display_buf(buf, v.u.st->cells[i]->v);
            }
            pr_buf_cstr(buf, " }");
            break;
        case PR_ENUM:
            pr_buf_cstr(buf, v.u.en->variant);
            if (v.u.en->payload != NULL) {
                pr_buf_cstr(buf, "(");
                pr_display_buf(buf, *v.u.en->payload);
                pr_buf_cstr(buf, ")");
            }
            break;
        case PR_ARRAY:
            pr_buf_cstr(buf, "[");
            for (i = 0; i < v.u.ar->len; i++) {
                if (i > 0) pr_buf_cstr(buf, ", ");
                pr_display_buf(buf, v.u.ar->elems[i]->v);
            }
            pr_buf_cstr(buf, "]");
            break;
        case PR_MAP:
            pr_buf_cstr(buf, "Map { ");
            for (i = 0; i < v.u.mp->len; i++) {
                if (i > 0) pr_buf_cstr(buf, ", ");
                pr_display_buf(buf, v.u.mp->keys[i]);
                pr_buf_cstr(buf, ": ");
                pr_display_buf(buf, v.u.mp->vals[i]->v);
            }
            pr_buf_cstr(buf, " }");
            break;
        case PR_BOX:
            if (v.u.bx->has) {
                snprintf(tmp, sizeof(tmp), "Box(%lld)", (long long)v.u.bx->v);
                pr_buf_cstr(buf, tmp);
            } else {
                pr_buf_cstr(buf, "Box(empty)");
            }
            break;
        case PR_TUPLE:
            pr_buf_cstr(buf, "(");
            for (i = 0; i < v.u.tu->len; i++) {
                if (i > 0) pr_buf_cstr(buf, ", ");
                pr_display_buf(buf, v.u.tu->elems[i]);
            }
            pr_buf_cstr(buf, ")");
            break;
        case PR_CLOSURE: case PR_FNREF:
            pr_buf_cstr(buf, "<fn>");
            break;
        default: /* PR_UNIT */
            pr_buf_cstr(buf, "()");
            break;
    }
}
static PrStr pr_display_str(PrValue v) {
    PrBuf buf;
    PrStr out;
    buf.data = NULL; buf.len = 0; buf.cap = 0;
    pr_display_buf(&buf, v);
    if (buf.data == NULL) {
        buf.data = (char *)pr_alloc(1);
        buf.data[0] = '\0';
    }
    out.data = buf.data;
    out.len = buf.len;
    return out;
}
static void pr_write_display(PrValue v) {
    PrStr s = pr_display_str(v);
    if (s.len > 0) fwrite(s.data, 1, (size_t)s.len, stdout);
}

/* ---- constructors ---- */
static PrValue pr_make_struct(const char *name, int64_t n,
                              const char **fields, PrValue *values) {
    PrStruct *st = (PrStruct *)pr_alloc(sizeof(PrStruct));
    PrValue r;
    int64_t i;
    st->name = name;
    st->n = n;
    st->fields = NULL;
    st->cells = NULL;
    if (n > 0) {
        st->fields = (const char **)pr_alloc(sizeof(const char *) * (size_t)n);
        st->cells = (PrCell **)pr_alloc(sizeof(PrCell *) * (size_t)n);
        for (i = 0; i < n; i++) {
            st->fields[i] = fields[i];
            st->cells[i] = pr_cell_new(values[i]);
        }
    }
    r.tag = PR_STRUCT; r.u.st = st;
    return r;
}
static PrValue pr_make_enum(const char *enum_name, const char *variant,
                            PrValue payload, int has_payload) {
    PrEnum *en = (PrEnum *)pr_alloc(sizeof(PrEnum));
    PrValue r;
    en->enum_name = enum_name;
    en->variant = variant;
    en->payload = NULL;
    if (has_payload) {
        en->payload = (PrValue *)pr_alloc(sizeof(PrValue));
        *en->payload = payload;
    }
    r.tag = PR_ENUM; r.u.en = en;
    return r;
}
static PrValue pr_some(PrValue v) { return pr_make_enum("Option", "Some", v, 1); }
static PrValue pr_none(void) { return pr_make_enum("Option", "None", pr_unit(), 0); }
static PrArray *pr_array_new(int64_t cap) {
    PrArray *ar = (PrArray *)pr_alloc(sizeof(PrArray));
    ar->len = 0;
    ar->cap = cap;
    ar->elems = NULL;
    if (cap > 0) ar->elems = (PrCell **)pr_alloc(sizeof(PrCell *) * (size_t)cap);
    return ar;
}
static void pr_array_push_cell(PrArray *ar, PrCell *cell) {
    if (ar->len == ar->cap) {
        ar->cap = ar->cap == 0 ? 4 : ar->cap * 2;
        ar->elems = (PrCell **)pr_realloc(ar->elems,
                                          sizeof(PrCell *) * (size_t)ar->cap);
    }
    ar->elems[ar->len] = cell;
    ar->len += 1;
}
static PrValue pr_array_value(PrArray *ar) {
    PrValue r; r.tag = PR_ARRAY; r.u.ar = ar; return r;
}
static PrValue pr_make_array(PrValue *values, int64_t n) {
    PrArray *ar = pr_array_new(n);
    int64_t i;
    for (i = 0; i < n; i++) pr_array_push_cell(ar, pr_cell_new(values[i]));
    return pr_array_value(ar);
}
static PrValue pr_array_repeat(PrValue value, int64_t count) {
    PrArray *ar = pr_array_new(count > 0 ? count : 0);
    int64_t i;
    for (i = 0; i < count; i++) pr_array_push_cell(ar, pr_cell_new(value));
    return pr_array_value(ar);
}
static PrMap *pr_map_new(void) {
    PrMap *mp = (PrMap *)pr_alloc(sizeof(PrMap));
    mp->keys = NULL;
    mp->vals = NULL;
    mp->len = 0;
    mp->cap = 0;
    return mp;
}
static PrValue pr_map_value(PrMap *mp) {
    PrValue r; r.tag = PR_MAP; r.u.mp = mp; return r;
}
static PrValue pr_box_value(int has, int64_t v) {
    PrBox *bx = (PrBox *)pr_alloc(sizeof(PrBox));
    PrValue r;
    bx->has = has;
    bx->v = v;
    r.tag = PR_BOX; r.u.bx = bx;
    return r;
}
/* Map key equality mirrors interp key_eq: scalar keys only, and
   cross-type keys never match (Bool(true) != Int(1)); the distinct
   PR_BOOL/PR_INT/PR_CHAR tags give that for free. */
static int pr_key_eq(PrValue a, PrValue b) {
    if (a.tag != b.tag) return 0;
    if (a.tag != PR_INT && a.tag != PR_BOOL && a.tag != PR_CHAR) return 0;
    return a.u.i == b.u.i;
}
static int64_t pr_map_find(PrMap *mp, PrValue key) {
    int64_t i;
    for (i = 0; i < mp->len; i++) {
        if (pr_key_eq(mp->keys[i], key)) return i;
    }
    return -1;
}
static PrValue pr_make_range(PrValue start_v, PrValue end_v, int inclusive) {
    int64_t start = pr_as_int(start_v);
    int64_t end = pr_as_int(end_v);
    int64_t i = start;
    PrArray *ar = pr_array_new(0);
    while (i < end || (inclusive && i == end)) {
        pr_array_push_cell(ar, pr_cell_new(pr_int(i)));
        if (ar->len > 1000000) pr_trap("range too large");
        if (i == end) break;
        i += 1;
    }
    return pr_array_value(ar);
}
static PrValue pr_make_tuple(PrValue *values, int64_t n) {
    PrTuple *tu = (PrTuple *)pr_alloc(sizeof(PrTuple));
    PrValue r;
    int64_t i;
    tu->len = n;
    tu->elems = NULL;
    if (n > 0) {
        tu->elems = (PrValue *)pr_alloc(sizeof(PrValue) * (size_t)n);
        for (i = 0; i < n; i++) tu->elems[i] = values[i];
    }
    r.tag = PR_TUPLE; r.u.tu = tu;
    return r;
}
static PrValue pr_make_closure(int64_t fn, PrValue *captures, int64_t n) {
    PrClosure *cl = (PrClosure *)pr_alloc(sizeof(PrClosure));
    PrValue r;
    int64_t i;
    cl->fn = fn;
    cl->ncaps = n;
    cl->caps = NULL;
    if (n > 0) {
        cl->caps = (PrCell **)pr_alloc(sizeof(PrCell *) * (size_t)n);
        for (i = 0; i < n; i++) {
            cl->caps[i] = captures[i].tag == PR_REF
                ? captures[i].u.ref : pr_cell_new(captures[i]);
        }
    }
    r.tag = PR_CLOSURE; r.u.cl = cl;
    return r;
}

/* ---- places and accessors (mirror Exec::exec_instr) ---- */
static PrValue pr_store(PrValue place, PrValue value, int through_ref) {
    if (place.tag != PR_REF) pr_trap("store through non-reference");
    if (through_ref && place.u.ref->v.tag == PR_REF) {
        place.u.ref->v.u.ref->v = value;
    } else {
        place.u.ref->v = value;
    }
    return pr_unit();
}
static int pr_parse_lane(const char *s, int64_t *out) {
    int64_t v = 0;
    int any = 0;
    if (*s == '+') s++;
    for (; *s != '\0'; s++) {
        if (*s < '0' || *s > '9') return 0;
        any = 1;
        if (v > (INT64_MAX - 9) / 10) return 0;
        v = v * 10 + (*s - '0');
    }
    if (!any) return 0;
    *out = v;
    return 1;
}
static PrValue pr_field_ref(PrValue base, const char *field) {
    PrValue v = pr_deref(base);
    int64_t i;
    if (v.tag == PR_STRUCT) {
        for (i = 0; i < v.u.st->n; i++) {
            if (strcmp(v.u.st->fields[i], field) == 0) {
                return pr_ref(v.u.st->cells[i]);
            }
        }
        pr_trapf("no field `%s`", field);
    } else if (v.tag == PR_TUPLE) {
        int64_t index;
        if (!pr_parse_lane(field, &index)) pr_trap("bad tuple lane");
        if (index < 0 || index >= v.u.tu->len) pr_trap("tuple lane out of range");
        /* Fresh cell: writes do not alias the tuple, as in the IR. */
        return pr_ref(pr_cell_new(v.u.tu->elems[index]));
    }
    pr_trap("field access on non-struct");
    return pr_unit();
}
static PrValue pr_index_ref(PrValue base, PrValue index_v) {
    int64_t index = pr_as_int(index_v);
    PrValue v = pr_deref(base);
    if (v.tag != PR_ARRAY) pr_trap("index on non-array");
    if (index < 0 || index >= v.u.ar->len) {
        pr_trapf("index %lld out of bounds", (long long)index);
    }
    return pr_ref(v.u.ar->elems[index]);
}
static PrValue pr_index_value(PrValue base, PrValue index_v) {
    PrValue v = pr_deref(base);
    int64_t index = pr_as_int(index_v);
    if (v.tag == PR_ARRAY) {
        if (index < 0 || index >= v.u.ar->len) {
            pr_trapf("index %lld out of bounds trap", (long long)index);
        }
        return v.u.ar->elems[index]->v;
    } else if (v.tag == PR_STR) {
        if (index < 0 || index >= v.u.s.len) {
            pr_trapf("index %lld out of bounds trap", (long long)index);
        }
        return pr_int((int64_t)(unsigned char)v.u.s.data[index]);
    }
    pr_trap("index on non-array");
    return pr_unit();
}
static PrValue pr_len(PrValue value) {
    PrValue v = pr_deref(value);
    if (v.tag == PR_STR) return pr_int(v.u.s.len);
    if (v.tag == PR_ARRAY) return pr_int(v.u.ar->len);
    return pr_int(0);
}
static PrValue pr_snapshot(PrValue value) {
    PrValue v = pr_deref(value);
    PrArray *ar;
    int64_t i;
    if (v.tag != PR_ARRAY) {
        pr_trap("for loop over non-iterable (Phase 1: range/array)");
    }
    ar = pr_array_new(v.u.ar->len);
    for (i = 0; i < v.u.ar->len; i++) {
        pr_array_push_cell(ar, pr_cell_new(v.u.ar->elems[i]->v));
    }
    return pr_array_value(ar);
}
static PrValue pr_is_enum(PrValue value) {
    return pr_bool(pr_deref(value).tag == PR_ENUM);
}
static PrValue pr_is_variant(PrValue value, const char *variant) {
    PrValue v = pr_deref(value);
    return pr_bool(v.tag == PR_ENUM && strcmp(v.u.en->variant, variant) == 0);
}
static PrValue pr_enum_payload(PrValue value) {
    PrValue v = pr_deref(value);
    if (v.tag == PR_ENUM && v.u.en->payload != NULL) return *v.u.en->payload;
    return pr_unit();
}
static PrValue pr_tuple_elem(PrValue value, int64_t index) {
    PrValue v = pr_deref(value);
    if (v.tag == PR_TUPLE && index >= 0 && index < v.u.tu->len) {
        return v.u.tu->elems[index];
    }
    return pr_unit();
}
static PrValue pr_normalize_try(PrValue value) {
    if (value.tag != PR_ENUM) return value;
    return pr_make_enum(
        strcmp(value.u.en->variant, "None") == 0 ? "Option" : "Result",
        value.u.en->variant,
        value.u.en->payload != NULL ? *value.u.en->payload : pr_unit(),
        value.u.en->payload != NULL);
}
static const char *pr_type_name(PrValue recv) {
    PrValue v = pr_deref(recv);
    switch (v.tag) {
        case PR_STRUCT: return v.u.st->name;
        case PR_ENUM: return v.u.en->enum_name;
        case PR_STR: return "String";
        case PR_ARRAY: return "Vec";
        case PR_MAP: return "Map";
        case PR_BOX: return "Box";
        default: return "";
    }
}
static PrValue pr_call_value(PrValue callee, PrValue *args, int64_t nargs) {
    if (callee.tag == PR_FNREF) {
        return pr_call_fn(callee.u.fn, args, nargs, NULL, 0);
    } else if (callee.tag == PR_CLOSURE) {
        return pr_call_fn(callee.u.cl->fn, args, nargs,
                          callee.u.cl->caps, callee.u.cl->ncaps);
    }
    pr_trap("call of non-function value");
    return pr_unit();
}

/* ---- std method/builtin mutation helpers ---- */
static void pr_str_append(PrStr *s, const char *data, int64_t len) {
    if (len <= 0) return;
    s->data = (char *)pr_realloc(s->data, (size_t)(s->len + len) + 1);
    memcpy(s->data + s->len, data, (size_t)len);
    s->len += len;
    s->data[s->len] = '\0';
}
static PrValue pr_std_string_push(PrValue place, PrValue arg) {
    if (place.tag == PR_REF && place.u.ref->v.tag == PR_STR) {
        PrStr text = pr_display_str(arg);
        pr_str_append(&place.u.ref->v.u.s, text.data, text.len);
    }
    return pr_unit();
}
static PrValue pr_std_vec_push(PrValue place, PrValue arg) {
    if (place.tag == PR_REF && place.u.ref->v.tag == PR_ARRAY) {
        pr_array_push_cell(place.u.ref->v.u.ar, pr_cell_new(arg));
    }
    return pr_unit();
}
static PrValue pr_std_vec_pop(PrValue place) {
    if (place.tag == PR_REF && place.u.ref->v.tag == PR_ARRAY) {
        PrArray *ar = place.u.ref->v.u.ar;
        if (ar->len > 0) {
            ar->len -= 1;
            return pr_some(ar->elems[ar->len]->v);
        }
    }
    return pr_none();
}
static int pr_std_map_put(PrValue place, PrValue key, PrValue value) {
    PrMap *mp;
    int64_t at;
    if (place.tag != PR_REF || place.u.ref->v.tag != PR_MAP) return 0;
    mp = place.u.ref->v.u.mp;
    at = pr_map_find(mp, key);
    if (at >= 0) {
        mp->vals[at]->v = value;
        return 1;
    }
    if (mp->len == mp->cap) {
        mp->cap = mp->cap == 0 ? 4 : mp->cap * 2;
        mp->keys = (PrValue *)pr_realloc(mp->keys,
                                         sizeof(PrValue) * (size_t)mp->cap);
        mp->vals = (PrCell **)pr_realloc(mp->vals,
                                         sizeof(PrCell *) * (size_t)mp->cap);
    }
    mp->keys[mp->len] = key;
    mp->vals[mp->len] = pr_cell_new(value);
    mp->len += 1;
    return 1;
}
static int pr_std_map_remove(PrValue place, PrValue key) {
    PrMap *mp;
    int64_t at, i;
    if (place.tag != PR_REF || place.u.ref->v.tag != PR_MAP) return 0;
    mp = place.u.ref->v.u.mp;
    at = pr_map_find(mp, key);
    if (at < 0) return 0;
    for (i = at + 1; i < mp->len; i++) {
        mp->keys[i - 1] = mp->keys[i];
        mp->vals[i - 1] = mp->vals[i];
    }
    mp->len -= 1;
    return 1;
}
/* box_init always stores; box_set on an empty box is false and
   leaves it empty. The cell gets a fresh PrBox, matching the IR
   copy semantics of IrValue::Boxed for aliased copies. */
static int pr_std_box_store(PrValue place, int64_t x, int is_init) {
    if (place.tag != PR_REF || place.u.ref->v.tag != PR_BOX) return 0;
    if (!is_init && !place.u.ref->v.u.bx->has) return 0;
    place.u.ref->v = pr_box_value(1, x);
    return 1;
}

/* ---- arithmetic (mirror arith/compare/cast) ---- */
static const char *pr_op_names[] = {
    "+", "-", "*", "/", "%", "&", "|", "^", "<<", ">>",
    "==", "!=", "<", "<=", ">", ">="
};
static int pr_checked_add(int64_t a, int64_t b, int64_t *out) {
    if ((b > 0 && a > INT64_MAX - b) || (b < 0 && a < INT64_MIN - b)) return 0;
    *out = a + b;
    return 1;
}
static int pr_checked_sub(int64_t a, int64_t b, int64_t *out) {
    if ((b < 0 && a > INT64_MAX + b) || (b > 0 && a < INT64_MIN + b)) return 0;
    *out = a - b;
    return 1;
}
static int pr_checked_mul(int64_t a, int64_t b, int64_t *out) {
    if (a > 0) {
        if (b > 0) { if (a > INT64_MAX / b) return 0; }
        else if (b < INT64_MIN / a) return 0;
    } else if (b > 0) {
        if (a < INT64_MIN / b) return 0;
    } else if (a != 0 && b < INT64_MAX / a) {
        return 0;
    }
    *out = a * b;
    return 1;
}
static int64_t pr_shr(int64_t a, int64_t b) {
    /* Arithmetic shift without relying on implementation-defined >>. */
    if (a >= 0) return a >> b;
    return -1 - ((-(a + 1)) >> b);
}
static int pr_compare(PrValue lhs, PrValue rhs) {
    PrValue a = pr_deref(lhs);
    PrValue b = pr_deref(rhs);
    if (a.tag == PR_FLOAT || b.tag == PR_FLOAT) {
        double x = pr_as_float(a);
        double y = pr_as_float(b);
        if (x < y) return -1;
        if (x > y) return 1;
        if (x == y) return 0;
        return 1; /* NaN unordered: treat as not-equal, as in the IR */
    } else if (a.tag == PR_STR && b.tag == PR_STR) {
        int64_t n = a.u.s.len < b.u.s.len ? a.u.s.len : b.u.s.len;
        int c = n > 0 ? memcmp(a.u.s.data, b.u.s.data, (size_t)n) : 0;
        if (c != 0) return c < 0 ? -1 : 1;
        if (a.u.s.len < b.u.s.len) return -1;
        if (a.u.s.len > b.u.s.len) return 1;
        return 0;
    } else if (a.tag == PR_BOOL && b.tag == PR_BOOL) {
        if (a.u.i < b.u.i) return -1;
        if (a.u.i > b.u.i) return 1;
        return 0;
    } else {
        int64_t x = pr_as_int(a);
        int64_t y = pr_as_int(b);
        if (x < y) return -1;
        if (x > y) return 1;
        return 0;
    }
}
static PrValue pr_binary(int op, PrValue lhs, PrValue rhs) {
    PrValue a = pr_deref(lhs);
    PrValue b = pr_deref(rhs);
    int64_t x, y, out;
    if (op >= PR_OP_EQ) {
        int ord = pr_compare(lhs, rhs);
        switch (op) {
            case PR_OP_EQ: return pr_bool(ord == 0);
            case PR_OP_NE: return pr_bool(ord != 0);
            case PR_OP_LT: return pr_bool(ord < 0);
            case PR_OP_LE: return pr_bool(ord <= 0);
            case PR_OP_GT: return pr_bool(ord > 0);
            default: return pr_bool(ord >= 0);
        }
    }
    if (a.tag == PR_BOOL && b.tag == PR_BOOL) {
        switch (op) {
            case PR_OP_AND: return pr_bool(a.u.i && b.u.i);
            case PR_OP_OR: return pr_bool(a.u.i || b.u.i);
            case PR_OP_XOR: return pr_bool((a.u.i != 0) != (b.u.i != 0));
            default:
                pr_trapf("operator %s not supported on bool", pr_op_names[op]);
                return pr_unit();
        }
    }
    if (a.tag == PR_FLOAT || b.tag == PR_FLOAT) {
        double fx = pr_as_float(a);
        double fy = pr_as_float(b);
        switch (op) {
            case PR_OP_ADD: return pr_float(fx + fy);
            case PR_OP_SUB: return pr_float(fx - fy);
            case PR_OP_MUL: return pr_float(fx * fy);
            case PR_OP_DIV: return pr_float(fx / fy);
            default:
                pr_trapf("operator %s not supported on f64", pr_op_names[op]);
                return pr_unit();
        }
    }
    x = pr_as_int(a);
    y = pr_as_int(b);
    switch (op) {
        case PR_OP_ADD:
            if (!pr_checked_add(x, y, &out)) pr_trap("arithmetic overflow trap");
            return pr_int(out);
        case PR_OP_SUB:
            if (!pr_checked_sub(x, y, &out)) pr_trap("arithmetic overflow trap");
            return pr_int(out);
        case PR_OP_MUL:
            if (!pr_checked_mul(x, y, &out)) pr_trap("arithmetic overflow trap");
            return pr_int(out);
        case PR_OP_DIV:
            if (y == 0) pr_trap("division by zero trap");
            if (x == INT64_MIN && y == -1) pr_trap("arithmetic overflow trap");
            return pr_int(x / y);
        case PR_OP_REM:
            if (y == 0) pr_trap("division by zero trap");
            if (x == INT64_MIN && y == -1) pr_trap("arithmetic overflow trap");
            return pr_int(x % y);
        case PR_OP_AND: return pr_int(x & y);
        case PR_OP_OR: return pr_int(x | y);
        case PR_OP_XOR: return pr_int(x ^ y);
        case PR_OP_SHL:
            if (y < 0 || y >= 64) pr_trap("shift amount trap");
            return pr_int((int64_t)((uint64_t)x << (unsigned)y));
        case PR_OP_SHR:
            if (y < 0 || y >= 64) pr_trap("shift amount trap");
            return pr_int(pr_shr(x, y));
        default:
            pr_trapf("unknown operator %s", pr_op_names[op]);
            return pr_unit();
    }
}
static PrValue pr_neg(PrValue value) {
    PrValue v = pr_deref(value);
    int64_t x;
    if (v.tag == PR_FLOAT) return pr_float(-v.u.f);
    x = pr_as_int(v);
    if (x == INT64_MIN) pr_trap("arithmetic overflow trap");
    return pr_int(-x);
}
static int pr_char_valid(uint32_t c) {
    return c <= 0x10FFFFu && !(c >= 0xD800u && c <= 0xDFFFu);
}
static PrValue pr_cast(int kind, PrValue value) {
    PrValue v = pr_deref(value);
    switch (kind) {
        case PR_CAST_FLOAT:
            return pr_float(pr_as_float(v));
        case PR_CAST_BOOL:
            return pr_bool(pr_as_int(v) != 0 || pr_as_float(v) != 0.0);
        case PR_CAST_CHAR: {
            uint32_t c = (uint32_t)pr_as_int(v);
            if (!pr_char_valid(c)) pr_trap("invalid char cast trap");
            return pr_char((int64_t)c);
        }
        default: /* PR_CAST_INT */
            if (v.tag == PR_FLOAT) {
                if (isnan(v.u.f)) return pr_int(0);
                if (v.u.f >= (double)INT64_MAX) return pr_int(INT64_MAX);
                if (v.u.f <= (double)INT64_MIN) return pr_int(INT64_MIN);
                return pr_int((int64_t)v.u.f);
            }
            return pr_int(pr_as_int(v));
    }
}

/* ---- builtins (mirror Exec::call_builtin) ---- */
static PrValue pr_arg(PrValue *args, int64_t nargs, int64_t index) {
    return index < nargs ? args[index] : pr_unit();
}
static int pr_is_space(char c) {
    return c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\v' || c == '\f';
}
static void pr_trim(PrStr *s) {
    while (s->len > 0 && pr_is_space(s->data[0])) { s->data++; s->len--; }
    while (s->len > 0 && pr_is_space(s->data[s->len - 1])) s->len--;
}
static int pr_parse_i64(PrStr text, int64_t *out) {
    int64_t i = 0;
    int neg = 0;
    uint64_t limit, acc = 0;
    pr_trim(&text);
    if (text.len == 0) return 0;
    if (text.data[0] == '+' || text.data[0] == '-') {
        neg = text.data[0] == '-';
        i = 1;
    }
    if (i >= text.len) return 0;
    limit = neg ? (uint64_t)INT64_MAX + 1u : (uint64_t)INT64_MAX;
    for (; i < text.len; i++) {
        char c = text.data[i];
        uint64_t digit;
        if (c < '0' || c > '9') return 0;
        digit = (uint64_t)(c - '0');
        if (acc > (limit - digit) / 10u) return 0;
        acc = acc * 10u + digit;
    }
    if (neg) {
        *out = acc == (uint64_t)INT64_MAX + 1u ? INT64_MIN : -(int64_t)acc;
    } else {
        *out = (int64_t)acc;
    }
    return 1;
}
static int pr_parse_f64(PrStr text, double *out) {
    char *buf, *end = NULL;
    double v;
    int64_t i;
    pr_trim(&text);
    if (text.len == 0) return 0;
    for (i = 0; i < text.len; i++) {
        char c = text.data[i];
        /* Rust f64 parsing rejects hex floats and nan(payload),
           which strtod would otherwise accept. */
        if (c == '\0' || c == 'x' || c == 'X' || c == '(') return 0;
    }
    buf = (char *)pr_alloc((size_t)text.len + 1);
    memcpy(buf, text.data, (size_t)text.len);
    buf[text.len] = '\0';
    v = strtod(buf, &end);
    if (end == buf || *end != '\0') return 0;
    *out = v;
    return 1;
}
static PrValue pr_builtin(int code, PrValue *args, int64_t nargs) {
    PrValue a0 = pr_arg(args, nargs, 0);
    PrValue a1 = pr_arg(args, nargs, 1);
    PrValue a2 = pr_arg(args, nargs, 2);
    int64_t x = pr_as_int(a0);
    int64_t y = pr_as_int(a1);
    int64_t out;
    switch (code) {
        case PR_B_PRINT: case PR_B_EPRINT:
            if (nargs >= 1) pr_write_display(a0);
            return pr_int(0);
        case PR_B_PRINTLN: case PR_B_EPRINTLN:
            if (nargs >= 1) pr_write_display(a0);
            putchar('\n');
            return pr_int(0);
        case PR_B_PRINT_I64: case PR_B_PRINT_F64: case PR_B_PRINT_BOOL:
            pr_write_display(a0);
            return pr_int(0);
        case PR_B_PRINTLN_I64: case PR_B_PRINTLN_F64: case PR_B_PRINTLN_BOOL:
            pr_write_display(a0);
            putchar('\n');
            return pr_int(0);
        case PR_B_PANIC:
            pr_trapf("panic(%lld)", (long long)(nargs >= 1 ? x : 0));
            return pr_unit();
        case PR_B_WRAPPING_ADD:
            return pr_int((int64_t)((uint64_t)x + (uint64_t)y));
        case PR_B_WRAPPING_SUB:
            return pr_int((int64_t)((uint64_t)x - (uint64_t)y));
        case PR_B_WRAPPING_MUL:
            return pr_int((int64_t)((uint64_t)x * (uint64_t)y));
        case PR_B_WRAPPING_NEG:
            return pr_int((int64_t)(0u - (uint64_t)x));
        case PR_B_WRAPPING_SHL:
            return pr_int((int64_t)((uint64_t)x << (unsigned)(((y % 64) + 64) % 64)));
        case PR_B_WRAPPING_SHR:
            return pr_int(pr_shr(x, ((y % 64) + 64) % 64));
        case PR_B_CHECKED_ADD:
            return pr_checked_add(x, y, &out) ? pr_some(pr_int(out)) : pr_none();
        case PR_B_CHECKED_SUB:
            return pr_checked_sub(x, y, &out) ? pr_some(pr_int(out)) : pr_none();
        case PR_B_CHECKED_MUL:
            return pr_checked_mul(x, y, &out) ? pr_some(pr_int(out)) : pr_none();
        case PR_B_STRING_NEW:
            return pr_str_lit("", 0);
        case PR_B_STRING_LEN: case PR_B_STR_LEN: {
            PrValue v = pr_deref(a0);
            return pr_int(v.tag == PR_STR ? v.u.s.len : 0);
        }
        case PR_B_STRING_PUSH: case PR_B_STRING_PUSH_STR:
            return pr_std_string_push(a0, a1);
        case PR_B_VEC_NEW:
            return pr_array_value(pr_array_new(0));
        /* Init/clear/free reset the referenced cell to an empty
           vec whatever it held; a non-reference argument is
           unobservable and still returns 0. */
        case PR_B_VEC_INIT: case PR_B_VEC_CLEAR: case PR_B_VEC_FREE:
            if (a0.tag == PR_REF) a0.u.ref->v = pr_array_value(pr_array_new(0));
            return pr_int(0);
        case PR_B_VEC_GET: {
            PrValue v = pr_deref(a0);
            if (v.tag != PR_ARRAY) pr_trap("vec_get on non-vec");
            if (y < 0 || y >= v.u.ar->len) return pr_none();
            return pr_some(v.u.ar->elems[y]->v);
        }
        case PR_B_VEC_PUSH:
            (void)pr_std_vec_push(a0, a1);
            return pr_int(0);
        case PR_B_VEC_LEN: {
            PrValue v = pr_deref(a0);
            return pr_int(v.tag == PR_ARRAY ? v.u.ar->len : 0);
        }
        case PR_B_VEC_AT: {
            PrValue v = pr_deref(a0);
            if (v.tag != PR_ARRAY) pr_trap("vec_at on non-vec");
            if (y < 0 || y >= v.u.ar->len) {
                pr_trapf("vec_at index %lld out of bounds trap", (long long)y);
            }
            return v.u.ar->elems[y]->v;
        }
        case PR_B_VEC_SET:
            if (a0.tag == PR_REF && a0.u.ref->v.tag == PR_ARRAY &&
                y >= 0 && y < a0.u.ref->v.u.ar->len) {
                a0.u.ref->v.u.ar->elems[y]->v = a2;
                return pr_bool(1);
            }
            return pr_bool(0);
        case PR_B_VEC_POP:
            return pr_std_vec_pop(a0);
        case PR_B_MAP_NEW:
            return pr_map_value(pr_map_new());
        case PR_B_MAP_INIT: case PR_B_MAP_CLEAR: case PR_B_MAP_FREE:
            if (a0.tag == PR_REF) a0.u.ref->v = pr_map_value(pr_map_new());
            return pr_int(0);
        case PR_B_MAP_LEN: {
            PrValue v = pr_deref(a0);
            return pr_int(v.tag == PR_MAP ? v.u.mp->len : 0);
        }
        case PR_B_MAP_GET: case PR_B_MAP_CONTAINS: {
            PrValue v = pr_deref(a0);
            int64_t at = v.tag == PR_MAP
                ? pr_map_find(v.u.mp, pr_deref(a1)) : -1;
            if (code == PR_B_MAP_CONTAINS) return pr_bool(at >= 0);
            return at >= 0 ? pr_some(v.u.mp->vals[at]->v) : pr_none();
        }
        case PR_B_MAP_PUT:
            return pr_bool(pr_std_map_put(a0, pr_deref(a1), pr_deref(a2)));
        case PR_B_MAP_REMOVE:
            return pr_bool(pr_std_map_remove(a0, pr_deref(a1)));
        case PR_B_BOX_NEW:
            return pr_box_value(0, 0);
        case PR_B_BOX_INIT: case PR_B_BOX_SET:
            return pr_bool(pr_std_box_store(a0, y, code == PR_B_BOX_INIT));
        case PR_B_BOX_GET: {
            PrValue v = pr_deref(a0);
            if (v.tag == PR_BOX && v.u.bx->has) return pr_some(pr_int(v.u.bx->v));
            return pr_none();
        }
        case PR_B_BOX_FREE:
            if (a0.tag == PR_REF) a0.u.ref->v = pr_box_value(0, 0);
            return pr_int(0);
        /* math: domain errors are NaN, never a trap. The pi/e
           literals are the shortest spellings of the same doubles
           as Rust std::f64::consts::PI / E. */
        case PR_B_MATH_NAN:
            return pr_float(NAN);
        case PR_B_MATH_PI:
            return pr_float(3.141592653589793);
        case PR_B_MATH_E:
            return pr_float(2.718281828459045);
        case PR_B_MATH_ABS:
            return pr_float(fabs(pr_as_float(a0)));
        case PR_B_MATH_FLOOR:
            return pr_float(floor(pr_as_float(a0)));
        case PR_B_MATH_CEIL:
            return pr_float(ceil(pr_as_float(a0)));
        case PR_B_MATH_SQRT:
            return pr_float(sqrt(pr_as_float(a0)));
        case PR_B_MATH_EXP:
            return pr_float(exp(pr_as_float(a0)));
        case PR_B_MATH_LN: case PR_B_MATH_LOG10: {
            double fx = pr_as_float(a0);
            /* Pirbaba returns NaN for x <= 0 (log(0) is -inf). */
            if (fx <= 0.0) return pr_float(NAN);
            return pr_float(code == PR_B_MATH_LN ? log(fx) : log10(fx));
        }
        case PR_B_MATH_POW:
            return pr_float(pow(pr_as_float(a0), pr_as_float(a1)));
        case PR_B_MATH_SIN:
            return pr_float(sin(pr_as_float(a0)));
        case PR_B_MATH_COS:
            return pr_float(cos(pr_as_float(a0)));
        case PR_B_MATH_TAN:
            return pr_float(tan(pr_as_float(a0)));
        case PR_B_MATH_ATAN:
            return pr_float(atan(pr_as_float(a0)));
        case PR_B_MATH_ASIN:
            return pr_float(asin(pr_as_float(a0)));
        case PR_B_MATH_ACOS:
            return pr_float(acos(pr_as_float(a0)));
        case PR_B_MATH_FACT: {
            double fx = pr_as_float(a0);
            double acc = 1.0;
            double i;
            if (fx < 0.0 || fx != floor(fx) || fx > 170.0) {
                return pr_float(NAN);
            }
            for (i = 2.0; i <= fx; i += 1.0) acc *= i;
            return pr_float(acc);
        }
        case PR_B_PARSE_I64:
            return pr_parse_i64(pr_display_str(a0), &out)
                ? pr_some(pr_int(out)) : pr_none();
        case PR_B_PARSE_F64: {
            double fv;
            return pr_parse_f64(pr_display_str(a0), &fv)
                ? pr_some(pr_float(fv)) : pr_none();
        }
        case PR_B_CHAR_CODE:
            return pr_int(x);
        case PR_B_CHAR_OF: case PR_B_CHAR_FROM_CODE: {
            uint32_t c = (uint32_t)x;
            if (pr_char_valid(c)) {
                return code == PR_B_CHAR_FROM_CODE
                    ? pr_some(pr_char((int64_t)c)) : pr_char((int64_t)c);
            }
            if (code == PR_B_CHAR_FROM_CODE) return pr_none();
            pr_trap("char_of invalid codepoint trap");
            return pr_unit();
        }
        case PR_B_F64_BITS: {
            double fv = pr_as_float(a0);
            int64_t bits;
            memcpy(&bits, &fv, sizeof(bits));
            return pr_int(bits);
        }
        case PR_B_BITS_F64: {
            double fv;
            memcpy(&fv, &x, sizeof(fv));
            return pr_float(fv);
        }
        case PR_B_ARGC:
            return pr_int(0);
        case PR_B_FORGET:
            return pr_unit();
        default:
            pr_trap("builtin not in Phase 1 subset");
            return pr_unit();
    }
}
"##;

/// Dispatchers emitted after the per-module function/method/global
/// tables. Method resolution mirrors `Exec::call_method`: exact
/// (type, method) first, `"*"` trait-default fallback, then the
/// Phase 1 std stubs, then trap.
const DISPATCH: &str = r##"
static int64_t pr_depth = 0;
static PrValue pr_call_fn(int64_t idx, PrValue *args, int64_t nargs,
                          PrCell **caps, int64_t ncaps) {
    PrValue result;
    if (idx < 0 || idx >= PR_NFNS) pr_trap("unknown function");
    if (pr_depth >= 2000) {
        pr_trap("call depth limit exceeded (stack overflow guard)");
    }
    pr_depth += 1;
    result = pr_fns[idx](args, nargs, caps, ncaps);
    pr_depth -= 1;
    return result;
}
static PrValue pr_global_ref(int64_t idx, const char *name) {
    if (idx < 0 || idx >= PR_NGLOBALS || pr_globals[idx] == NULL) {
        pr_trapf("unknown name `%s`", name);
    }
    return pr_ref(pr_globals[idx]);
}
static PrValue pr_call_method(const char *name, PrValue recv_place,
                              PrValue recv, PrValue *args, int64_t nargs) {
    const char *type_name = pr_type_name(recv);
    int pass;
    int64_t i;
    for (pass = 0; pass < 2; pass++) {
        for (i = 0; i < PR_NMETHODS; i++) {
            const PrMethod *m = &pr_methods[i];
            int type_matches = pass == 0
                ? strcmp(m->type_name, type_name) == 0
                : strcmp(m->type_name, "*") == 0;
            if (type_matches && strcmp(m->method, name) == 0) {
                PrValue *call_args =
                    (PrValue *)pr_alloc(sizeof(PrValue) * (size_t)(nargs + 1));
                int64_t n = 0;
                if (m->receiver == 1) {
                    call_args[n] = recv_place; n += 1;
                } else if (m->receiver == 2) {
                    call_args[n] = pr_deref(recv_place); n += 1;
                }
                if (nargs > 0) {
                    memcpy(call_args + n, args, sizeof(PrValue) * (size_t)nargs);
                    n += nargs;
                }
                return pr_call_fn(m->fn, call_args, n, NULL, 0);
            }
        }
    }
    if (strcmp(type_name, "String") == 0 &&
        (strcmp(name, "push_str") == 0 || strcmp(name, "push") == 0)) {
        if (nargs >= 1) return pr_std_string_push(recv_place, args[0]);
        return pr_unit();
    }
    if (strcmp(type_name, "Vec") == 0 && strcmp(name, "push") == 0) {
        if (nargs >= 1) return pr_std_vec_push(recv_place, args[0]);
        return pr_unit();
    }
    if (strcmp(type_name, "Vec") == 0 && strcmp(name, "pop") == 0) {
        return pr_std_vec_pop(recv_place);
    }
    pr_trapf("no method `%s` on `%s` (Phase 1 subset)", name, type_name);
    return pr_unit();
}
"##;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{BasicBlock, IrFunction, ReceiverKind};

    fn emit_source(src: &str) -> String {
        let prog = crate::check_source(src).expect("check");
        let module = crate::ir::lower(&prog).expect("lower");
        emit_c(&module).expect("emit_c")
    }

    #[test]
    fn emits_c_for_struct_method_enum_closure_and_print() {
        let c = emit_source(
            "use std; \
             struct Counter { value: i64, step: i64 } \
             impl Counter { \
               fn bump(&mut self) -> i64 { \
                 self.value = self.value + self.step; \
                 return self.value; } } \
             enum Signal { Go(i64), Stop } \
             fn main() -> i64 { \
               let mut c: Counter = Counter { value: 10, step: 8 }; \
               let r: i64 = c.bump(); \
               let s: Signal = Signal::Go(r); \
               let f: fn(i64) -> i64 = |x: i64| -> i64 { return x + 1; }; \
               let w: i64 = println(\"hi\"); \
               match s { \
                 Go(v) => { return f(v) + w + 23; } \
                 Stop => { return 1; } \
               } \
               return 1; }",
        );
        // Runtime shape: tagged values, trap exit, entry point.
        assert!(c.contains("typedef struct PrValue PrValue;"), "{c}");
        assert!(c.contains("exit(101)"), "{c}");
        assert!(c.contains("int main(void)"), "{c}");
        assert!(c.contains("return (int)pr_as_int(pr_result);"), "{c}");
        // One C function per IR function, blocks as labels/gotos.
        assert!(c.contains("static PrFn pr_fns[]"), "{c}");
        assert!(c.contains("bb0:;"), "{c}");
        assert!(c.contains("goto bb"), "{c}");
        // The constructs in the program reach their runtime helpers.
        assert!(c.contains("pr_make_struct(\"Counter\""), "{c}");
        assert!(c.contains("pr_call_method(\"bump\""), "{c}");
        assert!(c.contains("pr_make_enum(\"Signal\", \"Go\""), "{c}");
        assert!(c.contains("pr_make_closure("), "{c}");
        assert!(c.contains("pr_call_value("), "{c}");
        assert!(c.contains("pr_builtin(PR_B_PRINTLN"), "{c}");
        assert!(c.contains("pr_binary(PR_OP_ADD"), "{c}");
        // Method table carries the receiver kind for &mut self.
        assert!(c.contains("{ \"Counter\", \"bump\""), "{c}");
    }

    #[test]
    fn emits_const_initializers_and_fn_refs() {
        let c = emit_source(
            "const LIMIT: i64 = 40; \
             fn inc(x: i64) -> i64 { return x + 1; } \
             fn main() -> i64 { \
               let f: fn(i64) -> i64 = inc; \
               return f(LIMIT) + 1; }",
        );
        assert!(c.contains("static PrCell *pr_globals[1];"), "{c}");
        assert!(c.contains("pr_globals[0] = pr_cell_new(pr_call_fn("), "{c}");
        assert!(c.contains("pr_global_ref(0, \"LIMIT\")"), "{c}");
        assert!(c.contains("pr_fnref("), "{c}");
    }

    #[test]
    fn emits_c_for_vec_map_box_and_math_std() {
        let c = emit_source(
            "use std; \
             fn main() -> i64 { \
               let mut total: i64 = 0; \
               let mut v: Vec<i64> = vec_new::<i64>(); \
               let a0: i64 = vec_init(&mut v); \
               let p0: i64 = vec_push(&mut v, 20); \
               if vec_set(&mut v, 0, 22) == true { total = total + 1; } \
               match vec_pop(&mut v) { \
                 Some(x) => { if x == 22 { total = total + 1; } } \
                 None => { } } \
               let c0: i64 = vec_clear(&mut v); \
               let mut m: Map<bool, i64> = map_new::<bool, i64>(); \
               let a1: i64 = map_init(&mut m); \
               if map_put(&mut m, true, 42) == true { total = total + 1; } \
               if map_contains(&m, true) == true { total = total + 1; } \
               if map_len(&m) == 1 { total = total + 1; } \
               match map_get(&m, true) { \
                 Some(x) => { if x == 42 { total = total + 1; } } \
                 None => { } } \
               if map_remove(&mut m, true) == true { total = total + 1; } \
               let mut b: Box = box_new(); \
               if box_init(&mut b, 42) == true { total = total + 1; } \
               if box_set(&mut b, 43) == true { total = total + 1; } \
               match box_get(&b) { \
                 Some(x) => { if x == 43 { total = total + 1; } } \
                 None => { } } \
               let f1: i64 = map_free(&mut m); \
               let f2: i64 = box_free(&mut b); \
               let f3: i64 = vec_free(&mut v); \
               if math_sqrt(144.0) == 12.0 { total = total + 1; } \
               if math_pow(2.0, 10.0) == 1024.0 { total = total + 1; } \
               if math_fact(5.0) == 120.0 { total = total + 1; } \
               if math_pi() > 3.14159 { total = total + 1; } \
               if math_e() > 2.71828 { total = total + 1; } \
               if math_ln(0.0) != math_ln(0.0) { total = total + 1; } \
               if total == 16 { return 42; } \
               return total; }",
        );
        // Every widened builtin reaches its C runtime case.
        for marker in [
            "pr_builtin(PR_B_VEC_SET",
            "pr_builtin(PR_B_VEC_CLEAR",
            "pr_builtin(PR_B_MAP_NEW",
            "pr_builtin(PR_B_MAP_PUT",
            "pr_builtin(PR_B_MAP_GET",
            "pr_builtin(PR_B_MAP_CONTAINS",
            "pr_builtin(PR_B_MAP_REMOVE",
            "pr_builtin(PR_B_MAP_LEN",
            "pr_builtin(PR_B_BOX_NEW",
            "pr_builtin(PR_B_BOX_INIT",
            "pr_builtin(PR_B_BOX_SET",
            "pr_builtin(PR_B_BOX_GET",
            "pr_builtin(PR_B_MATH_SQRT",
            "pr_builtin(PR_B_MATH_POW",
            "pr_builtin(PR_B_MATH_FACT",
            "pr_builtin(PR_B_MATH_PI",
            "pr_builtin(PR_B_MATH_E",
            "pr_builtin(PR_B_MATH_LN",
            "case PR_B_MAP_PUT:",
            "case PR_B_BOX_GET:",
            "case PR_B_MATH_FACT:",
            "typedef struct PrMap {",
            "typedef struct PrBox {",
            "pr_std_map_put",
            "pr_std_box_store",
            "return pr_float(sqrt(pr_as_float(a0)));",
        ] {
            assert!(c.contains(marker), "missing {marker} in:\n{c}");
        }
    }

    #[test]
    fn empty_module_is_diagnostic_not_panic() {
        let err = emit_c(&IrModule::default()).expect_err("no main must diagnose");
        assert!(err.iter().any(|d| d.msg.contains("no `main`")), "{err:?}");
    }

    #[test]
    fn unknown_builtin_is_diagnostic_not_stub() {
        let module = IrModule {
            functions: vec![IrFunction {
                name: "main".to_string(),
                params: Vec::new(),
                ret: IrType::I64,
                locals: vec![("t".to_string(), IrType::Unknown)],
                blocks: vec![BasicBlock {
                    id: 0,
                    label: "entry".to_string(),
                    instrs: vec![crate::ir::Instr {
                        dest: Some(0),
                        ty: IrType::Unknown,
                        kind: InstrKind::CallBuiltin {
                            name: "nosuch_builtin".to_string(),
                            args: Vec::new(),
                        },
                    }],
                    term: Terminator::Return(Some(Operand::Local(0))),
                }],
                entry: 0,
                receiver: ReceiverKind::None,
                capture_locals: Vec::new(),
                arg_locals: Vec::new(),
            }],
            ..IrModule::default()
        };
        let err = emit_c(&module).expect_err("unknown builtin must diagnose");
        assert!(
            err.iter().any(|d| d.msg.contains("nosuch_builtin")),
            "{err:?}"
        );
    }
}
