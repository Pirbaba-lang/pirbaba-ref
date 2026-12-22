# Native / C codegen from the reference IR: design, and why deferred

Status: **design only, not implemented** (Phase 2, worker C). The
task allowed a prototype C emission behind an `emit-c` flag *if
feasible in-phase*, with an explicit preference for a working IR
over a half C backend. The IR + lowering + IR interpreter +
corpus behaviour-equality tests are the delivered slice; this
document is the honest deferral record, not a stub pretending to be
a backend. There is no `emit-c` flag: a flag that emits C for a
toy subset and diagnoses the rest would invite exactly the
binary-equivalence reading the reference must never claim.

## Why defer

1. **The oracle's job is behaviour, not codegen.** pirbaba-ref exists
   to define expected stdout/exit/trap behaviour independently and
   to catch product-compiler bugs by differential testing. A C
   backend adds a third semantics surface (C undefined behaviour,
   integer promotion, float formatting) that can diverge for reasons
   having nothing to do with Pirbaba, diluting every future finding.
2. **The IR is not yet proven.** It lands this phase; its corpus
   behaviour equality is CI's verdict to give. Building codegen on
   an unproven IR stacks two unverified layers.
3. **The hard parts are the unglamorous ones.** Checked-overflow
   traps, bounds traps, defer-on-every-edge, closure environments,
   tagged enums with payloads, string/Vec runtime, float display
   (`{:.6}`), and exit-code truncation all need a runtime shim.
   A subset emitter that skips these is a demo, not a prototype
   that measures anything.
4. **CI cost.** Verifying emitted C means a C compiler step in CI
   plus compile-and-run diffing per corpus case — a real harness,
   worth doing deliberately, not as a rider on the IR phase.

## Design sketch (when a future phase takes it)

Target: C11, one translation unit, no dependencies beyond libc.
Emission from `IrModule` only (never from AST), so the IR stays the
single semantics bottleneck and `run-ir` vs compiled-C becomes
another behaviour-equality differential of exactly the same shape
as AST-vs-IR (stdout / exit / trap presence).

- **Values.** Tagged struct `PrValue { int tag; union { int64_t i;
  double f; int b; PrStr s; PrStruct *st; PrEnum *en; PrArray *ar;
  PrTuple *tu; PrCell *ref; PrClosure *cl; } }` mirroring `IrValue`
  one-to-one. Cells are heap boxes (`PrCell { PrValue v; }`);
  variable slots hold `PrCell*`, exactly the IR memory model, so
  aliasing/capture/`&mut self` need no special casing. No GC:
  leak-on-exit is acceptable for a reference oracle (documented,
  bounded by step limit); refcounting only if a corpus case needs
  long-running loops.
- **Functions/blocks.** One C function per `IrFunction`; locals are
  C variables `%N` -> `vN`; basic blocks are labels `bbN:` with
  `goto` terminators; `Branch` is `if (truthy) goto .. else goto ..`;
  `Return` is C `return`; `Trap(msg)` calls `pr_trap(msg)` which
  prints to stderr and exits 101. Closures: function pointer plus
  captured-cell array in `PrClosure`; `CallValue` dispatches on tag.
  Methods: `CallMethod` becomes a runtime dispatch helper keyed by
  (tag/type-name, method-name) over the module's method table —
  deliberately the same dynamic dispatch as the IR interpreter
  until static receiver typing exists in lowering.
- **Checked arithmetic.** `+ - *` via `__builtin_*_overflow`
  (GCC/Clang) with a portable fallback; `/ %` guard zero and
  `INT64_MIN / -1`; shifts guard range. Float ops plain C `double`
  (IEEE, matching the interpreter); display via `printf("%f")`
  with the same 6-decimal shape, verified per corpus case rather
  than assumed identical.
- **Builtins/runtime.** A small `pr_runtime` section emitted ahead
  of user functions implementing the Phase 1 builtin set
  (print family, wrapping/checked, String/Vec basics over the
  tagged array, parse helpers via `strtoll`/`strtod` with full-
  consumption checks to match Rust `parse`). Anything outside the
  subset is a lowering-style diagnostic at emit time, never a
  silent stub.
- **Entry.** `main` runs const initializers in order, calls the
  Pirbaba `main`, returns its `as_int` truncated by the OS exactly
  as the product binary's exit code is.
- **Verification harness.** CI step: for each corpus accept case,
  `pirbaba-ref emit-c` -> `cc -std=c11 -O1` -> run -> compare
  stdout/exit/trap-presence against `run-ir`. Same bar, third
  implementation. Fuzz corpus (worker B) plugs in identically.

## What would change the decision

- IR behaviour equality green in CI over corpus + fuzz at scale.
- A concrete need: e.g. a product-compiler bug class that only
  manifests under native execution and needs a second native
  reference, or a portability target the product cannot yet reach.
- Owner ruling that codegen belongs in the reference at all —
  it borders the "not a rewrite/replacement" charter, so the call
  is the owner's, with this document as the costed option.
