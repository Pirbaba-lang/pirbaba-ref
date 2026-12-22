# Reference IR (Phase 2, worker C)

Status: implemented in `src/ir.rs`; CLI `pirbaba-ref ir <file.prr>`
(pretty-print) and `pirbaba-ref run-ir <file.prr>` (execute).
Verification is CI-only like everything else in this repo; nothing
here is claimed green until CI says so on the exact commit.

## Purpose

The tree-walking interpreter (`src/interp.rs`) defines expected
behaviour directly from the AST, with control flow implicit in Rust
recursion (pending return/break values, defer frames, short-circuit
evaluation). The IR makes that control flow explicit — basic blocks,
terminators, named locals — and a second, structurally independent
executor runs it. Agreement between the two paths on a program is
evidence against a whole class of silent mistakes in either one
(mis-lowered loop exits, defer ordering, match fall-through, `?`
propagation, closure capture aliasing).

This is **behaviour equality only**. No claim is made that IR
execution resembles the native code the product compiler emits, that
instruction counts mean anything, or that the IR is a model of the
product's internal representation. The assembly self-hosted compiler
remains the product; this is measuring equipment.

## Design

- **Typed, generics erased.** `IrType` mirrors the AST type with
  generic arguments dropped to the named head (`Vec<i64>` -> `Vec`,
  `Option<i64>` -> `Option`), matching the checker's erasure.
  Temporaries whose type lowering does not track are `?`
  (`IrType::Unknown`), printed honestly rather than guessed.
- **Basic blocks + terminators.** `Goto`, `Branch`, `Return`,
  `Trap`. Every structured construct lowers to explicit edges:
  `if`/`else`, `while`, `for` (cond/body/step/exit), `match`
  (per-arm test block, guard block, join; final fall-through is a
  `Trap` terminator, mirroring the runtime non-exhaustive trap),
  `&&`/`||` (right side is its own block), `?` (success / return /
  passthrough blocks).
- **Cell memory model.** Every named variable is a heap cell
  (`Alloc`); its slot local holds a reference to the cell. Reads are
  `Load`, writes are `Store`. References are cell pointers, so `&x`,
  `*p = v`, field/index places (`FieldRef`/`IndexRef`), `&mut self`
  receivers, and closure captures (shared cells, not copies) alias
  exactly as in the AST interpreter. Bare assignment to a variable
  whose cell holds a reference writes through one level
  (`store_through`, the CL27 shape); deref/field/index assignment
  writes the target cell directly.
- **Tagged aggregate values.** Structs carry one cell per field;
  enums carry enum name + variant name + optional payload
  (`MakeStruct`/`MakeEnum`, `IsVariant`, `EnumPayload`). Arrays are
  vectors of cells; tuples are plain value vectors (tuple-lane
  places get a fresh cell, mirroring the AST interpreter, so writes
  to a lane are unobservable in both).
- **Functions.** Free functions keep their name; methods are mangled
  `Type::method` (trait defaults `*::method`, last impl wins, as in
  the interpreter's method table); closures become synthetic
  `closure$N` functions with captured cells passed by the caller;
  each `const` gets a `const$NAME` initializer function run in
  source order before `main`. Parameters are alloc'd slots stored
  from caller-filled arg locals, so parameter assignment and
  `&param` behave like any variable.
- **Method dispatch is dynamic.** Lowering has no static receiver
  type inference in the core subset, so `CallMethod` carries the
  receiver place (for `&self` aliasing), the receiver value, and the
  method name; the IR interpreter resolves on the tagged type, with
  the same std stubs (`len` is its own instruction; `push_str`,
  `push`, `pop`) and the same "no method" trap as `interp.rs`.
- **Defer is CFG edges.** Deferred expressions are registered per
  block scope during lowering and emitted (innermost scope first,
  reverse order within a frame) on every exit edge: fall-through,
  `return`, `break`, `continue`, and the `?`-failure return. Match
  arms do not open a defer frame (defers belong to the enclosing
  block), mirroring the AST interpreter.
- **Diagnostics, not panics.** Unsupported shapes (unknown callee on
  an unchecked program, `break` outside a loop, body-less
  extern/trait declarations, unknown macro shape, non-`Enum::Variant`
  paths) record a `Diag` and `lower` returns `Err`. On a program
  that passed `check_source`, a lowering diagnostic is a reference
  bug / finding — it must be reported, never silently skipped.

## Coverage of the core subset

Lowered and executed: functions/recursion, generics (erased,
turbofish included), `let` + tuple/ctor destructuring, assignment
(incl. compound and through-reference), `if`/`else if`/`else`,
`while`, `for` over ranges and arrays (snapshot iteration set),
`break`/`continue`, `match` with wildcard/binding/literal/ctor/tuple
patterns and guards, `Option`/`Result` + `?`, structs + inherent and
trait-default methods, enums, arrays (literal/repeat/index),
tuples, references and deref, closures with by-reference capture,
function references, consts, casts, bitwise/shift/float arithmetic
with the same checked-overflow/divide-by-zero/shift traps,
short-circuit logic, defer, the simple macro shape, `unsafe` blocks
(lowered as plain blocks, as in the AST interpreter), and the Phase 1
builtin set (print family, wrapping/checked arithmetic, String/Vec
basics, parse/char/bits helpers). All three language spellings arrive
already normalised by the parser, so Bangla/Banglish programs lower
identically.

## Behaviour comparison: the bar

For any program the checker accepts, the bar is:

1. `ir::lower` succeeds (a diagnostic here is a finding), and
2. AST-interpreter and IR-interpreter agree on **stdout**,
   **exit code**, and **trap presence** (trap message text is
   mirrored where practical but presence is the bar).

Enforced today by `corpus_ast_vs_ir_behaviour` in `src/ir.rs`, which
iterates `corpus/*.prr`, skips checker-rejected cases, and asserts
the above for every accepted case (with a floor on the compared
count so an empty corpus cannot pass vacuously), plus focused unit
tests (defer order, closure capture mutation, guard fall-through,
`?` + defer, for/break/continue, traps, consts/fn-refs, diagnostic
shapes, pretty-printer smoke).

**Fuzz-corpus hook (worker B).** Generated programs plug into the
same bar through the public API, no new harness needed:

```rust
match pirbaba_ref::check_source(&src) {
    Ok(prog) => {
        let ast = pirbaba_ref::interp::run(&prog);
        let ir = pirbaba_ref::ir::lower_and_run(&prog)
            .expect("accepted program must lower"); // else: finding
        assert_eq!(ast.stdout, ir.stdout);
        assert_eq!(ast.exit_code, ir.exit_code);
        assert_eq!(ast.trap.is_some(), ir.trap.is_some());
    }
    Err(_) => { /* checker owns reject behaviour */ }
}
```

At scale this is the differential that matters: thousands of
generated accept-cases where two independent control-flow
implementations must agree, on top of the existing three-way
comparison against released Pirbaba (`compare` subcommand). A
divergence is classified like any other: reference bug (one of the
two paths), or spec ambiguity if both reference paths agree against
the product. There is no binary-equivalence claim at any point:
stdout/exit/trap is the whole contract.

## Known limits (honest list)

- **Trap-time defers.** A runtime trap inside a block does not run
  that block's defers in the IR path; the AST interpreter does run
  them. Likewise a trap inside one deferred expression stops the
  remaining defers on that edge in the IR path. Fixing this needs
  trap-handler edges per scope; deferred until a corpus/fuzz case
  actually exercises it, and recorded here so a fuzz divergence of
  this shape is classified, not chased as a mystery.
- **Pending-flow exotics.** `return`/`break`/`?`-failure nested
  inside a larger expression (e.g. `foo({ return 5; })`,
  `foo(g()?)`) takes effect immediately at the terminator in the IR
  path; the AST interpreter finishes the enclosing statement first
  (the call still executes). Statement-level control flow — the
  checked corpus shape — is identical.
- **`let ... else`** blocks are not executed by either path (Phase 1
  interpreter limit, mirrored deliberately so the paths stay
  comparable). This is a semantics gap against the language, owned
  by whichever phase fixes the interpreter; the IR then follows.
- **Literal-pattern typing.** Pattern literal tests use the generic
  `==` comparison; the AST interpreter additionally requires the
  literal's type to match (e.g. `true` does not match `1`). Checked
  programs should not produce the distinguishing shape.
- **Method receiver temporaries.** A method call on a non-place
  receiver materialises a fresh cell for `&self`; the AST
  interpreter leaves `self` unbound in that shape. The IR behaviour
  is the more useful one; the divergence is confined to shapes the
  checker is expected to reject or that no corpus case uses.
- **No optimisation, no SSA.** Locals are slots and cells; the IR
  is a semantics artefact, not a performance one. Step/depth limits
  mirror the AST interpreter (20M steps, depth 2000) but count
  instructions, so limit-boundary programs can trap in one path
  first.
- **Phase 2 surface.** Async functions and std calls outside the
  Phase 1 builtin set (`IR_BUILTINS` in `src/ir.rs`: print family,
  wrapping/checked arithmetic, string/vec basics, parse/char/bits)
  lower to a diagnostic, never a runtime trap. The corpus
  behaviour test counts those programs as skipped. Widening the IR
  builtin set (map/box/string depth, math, env, file, unicode) and
  modelling futures/tasks is Phase 3 work.
- **Dyn dispatch** likewise lowers to a diagnostic (no dyn
  value/coercion model in the IR yet); the corpus behaviour test
  counts dyn programs as skipped.
