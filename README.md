# pirbaba-ref

Rust reference compiler for [Pirbaba](https://github.com/Pirbaba-lang/pirbaba-lang) — oracle and verifier, not a replacement.

The assembly self-hosted Pirbaba compiler is the product. This reference exists for three jobs:

1. **Define expected behaviour independently** — a second implementation of the language semantics, written from `LANGUAGE.md`, in a memory-safe language.
2. **Find segfault-class compiler bugs by differential testing** — the same corpus programs run through released Pirbaba and through this reference; every divergence is classified as a Pirbaba bug, a reference bug, or a spec ambiguity.
3. **Verify the borrow certificate** — independently re-check `--borrow-cert` sidecars.

It is explicitly **not** a rewrite of Pirbaba in Rust and must not be presented as one. Pirbaba bootstraps from assembly and self-hosts; this crate is the measuring instrument.

## Coverage (honest subset, Phase 2)

| Area | State |
|---|---|
| Lexer | Trilingual keywords (EN = Bangla = Banglish, normalised), Bangla identifiers and digits, strings/chars with escapes, comments |
| Parser | Core subset: fn/struct/enum/trait/impl, generics (erased), let/if/while/for/match, closures, defer, macros (simple `() => { ... }` rule only), async fn/await, `&dyn Trait`, use/mod with aliases |
| Checker | Name resolution, core type checking, move checking, shared-XOR-mut borrow model (statement-granularity last-use liveness; no CFG joins, no lifetime solving, trait bounds unverified), async scalar/await rules, dyn coercion + object safety, duplicate-name (splice collision) diagnosis |
| Interpreter | Tree-walking, deterministic, step/depth limited; traps mirror exit-101 semantics; std subset stubs (print family, String/Vec basics, wrapping/checked arithmetic, parse helpers); lazy futures + FIFO spawn queue driven at block_on/await/yield/sleep/select points, deep cancellation, drop-cancel, dyn vtable dispatch |
| Modules | Splice imports relative to the importing file (search: importing dir, dir/std, cwd/std, dir/../std, vendor fallback), dedup by canonical path, cycle-safe, namespace/item rename aliases; `use std;` resolves to the stub surface, not the product std tree |
| Reference IR (Phase 2) | Typed basic-block IR + AST lowering + IR interpreter (`src/ir.rs`); behaviour equality (stdout/exit/trap) vs the tree-walking interpreter asserted over the corpus in tests; design/limits in [docs/IR.md](docs/IR.md), deferred C codegen design in [docs/CODEGEN_DESIGN.md](docs/CODEGEN_DESIGN.md) |
| Differential harness | `compare` subcommand vs a released Pirbaba binary: accept/reject, stdout, exit code, signals |
| Borrow certificate | Full verifier: fact grammar, digest, caps, seq contiguity, contains/outlives closure, error rule, join LUB, tamper tests — semantics from the product checker (de facto spec, REF-4); see [docs/CERT.md](docs/CERT.md). Exit 42 valid / 1 invalid / 2 usage-IO, mirroring the product checker |

Phase 2 (worker A1) widened the subset with the async model, dyn
dispatch, and module splicing above; the exact scheduling model and
every known fidelity limit are in
[docs/ASYNC_DYN_MODULES.md](docs/ASYNC_DYN_MODULES.md), and shapes
that may postdate Pirbaba 0.12.0 live in `corpus-probes/` outside
the compare set.

Not covered: threads, raw pointers/syscalls (unsafe builtins), full std (net/TLS/SQLite/JSON/HTTP/regex), codegen, LSP, package manager. Programs using those are rejected or stubbed with a diagnostic — never silently mis-run, and the reference never panics on bad input (parser fuzz cases are in the test suite).

Phase 2 (worker A2) widens the std surface in checker + interpreter from one shared model (`src/stdmodel.rs`): Vec/String/Map/Box/Cell depth, math, deterministic-test-env, real-filesystem file IO, unicode basics, trilingual std spellings. Per-function fidelity (real/stub/diagnostic) is in [docs/STD_FIDELITY.md](docs/STD_FIDELITY.md); uncertain semantics are probes in `corpus-probes/`, not corpus cases. net/TLS/SQLite/JSON/HTTP/regex/threads remain explicit diagnostics.

Spec extraction notes, including every ambiguity found: [docs/SPEC_NOTES.md](docs/SPEC_NOTES.md).

## Usage

```sh
cargo run -- check corpus/01_arithmetic.prr   # accept/reject with diagnostics
cargo run -- run corpus/01_arithmetic.prr     # interpret; exit code = main return
cargo run -- ast corpus/13_banglish_program.prr
cargo run -- ir corpus/09_enums_match.prr     # reference IR pretty-print
cargo run -- run-ir corpus/09_enums_match.prr # execute via IR interpreter
cargo run -- compare corpus --pirbaba /path/to/pirbaba   # differential run
cargo run -- cert-verify prog.borrow-cert
cargo run -- fuzz --seed 20261222 --count 300 --pirbaba /path/to/pirbaba --out fuzz-out
cargo run -- parse-fuzz --seed 20261222 --count 5000 --corpus corpus
```

Differential fuzzing (seeded generated programs, divergence
classification, parser fuzz): [docs/FUZZING.md](docs/FUZZING.md).
CI runs count=300 report-only (divergences are findings with repro
files; only a reference panic fails the step); count=2000 is a
workflow_dispatch deep run.

Verification is CI-only (GitHub Actions: fmt, clippy `-D warnings`, tests, release build, differential corpus against checksum-verified Pirbaba v0.12.0). No Python anywhere in this repo.

## Corpus

`corpus/` holds fresh differential programs: accept+run core cases in all three languages, reject cases (type mismatch, immutable assign, use-after-move, borrow conflict, unknown name, wrong arg count, non-exhaustive match, reserved binding), and named segfault-contrast cases (`segfault_cl30_macro.prr`, `segfault_cl48_outparam.prr`) where the reference must diagnose/run cleanly regardless of what released Pirbaba does. See [corpus/README.md](corpus/README.md).

## Phase 1 results (CI-verified)

Differential corpus (38 programs) vs checksum-verified Pirbaba
v0.12.0: **34 agree, 2 diverge, 2 segfault-contrast**. The open
divergence is a Pirbaba bug candidate (second qualified-pattern enum
match exits 3 instead of 42); both segfault-contrast shapes run or
reject cleanly on 0.12.0 — no segfault reproduced in isolation.
Full classification: [docs/FINDINGS.md](docs/FINDINGS.md).

## Phase 2 gates

- Widen the subset (async model, dyn, module splicing done by A1; full std surface remains)
- Codegen comparison (reference IR vs Pirbaba output behaviour at scale)
- Borrow-certificate proof: model re-check implemented against the checker-specified format; remaining gate is the creator-side format spec (REF-4 list in [docs/CERT.md](docs/CERT.md)) and differential fuzzing of both checkers on mutated certs
- Differential fuzzing at scale (generated programs, both compilers, divergence classification)
