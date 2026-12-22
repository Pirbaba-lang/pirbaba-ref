# pirbaba-ref

Rust reference compiler for [Pirbaba](https://github.com/Pirbaba-lang/pirbaba-lang) — oracle and verifier, not a replacement.

The assembly self-hosted Pirbaba compiler is the product. This reference exists for three jobs:

1. **Define expected behaviour independently** — a second implementation of the language semantics, written from `LANGUAGE.md`, in a memory-safe language.
2. **Find segfault-class compiler bugs by differential testing** — the same corpus programs run through released Pirbaba and through this reference; every divergence is classified as a Pirbaba bug, a reference bug, or a spec ambiguity.
3. **Verify the borrow certificate** — independently re-check `--borrow-cert` sidecars.

It is explicitly **not** a rewrite of Pirbaba in Rust and must not be presented as one. Pirbaba bootstraps from assembly and self-hosts; this crate is the measuring instrument.

## Phase 1 coverage (honest subset)

| Area | State |
|---|---|
| Lexer | Trilingual keywords (EN = Bangla = Banglish, normalised), Bangla identifiers and digits, strings/chars with escapes, comments |
| Parser | Core subset: fn/struct/enum/trait/impl, generics (erased), let/if/while/for/match, closures, defer, macros (simple `() => { ... }` rule only), modules recorded not spliced |
| Checker | Name resolution, core type checking, move checking, shared-XOR-mut borrow model (block-scoped liveness; no NLL/CFG joins, no lifetime solving, trait bounds unverified) |
| Interpreter | Tree-walking, deterministic, step/depth limited; traps mirror exit-101 semantics; std subset stubs (print family, String/Vec basics, wrapping/checked arithmetic, parse helpers) |
| Differential harness | `compare` subcommand vs a released Pirbaba binary: accept/reject, stdout, exit code, signals |
| Borrow certificate | Structural verifier sketch only — exact line format/digest are undocumented; full model re-check is a Phase 2 gate needing the format spec |

Not covered in Phase 1: async/threads, dyn dispatch, raw pointers/syscalls (unsafe builtins), full std (net/TLS/SQLite/JSON/HTTP/regex), codegen, LSP, package manager. Programs using those are rejected or stubbed with a diagnostic — never silently mis-run, and the reference never panics on bad input (parser fuzz cases are in the test suite).

Spec extraction notes, including every ambiguity found: [docs/SPEC_NOTES.md](docs/SPEC_NOTES.md).

## Usage

```sh
cargo run -- check corpus/01_arithmetic.prr   # accept/reject with diagnostics
cargo run -- run corpus/01_arithmetic.prr     # interpret; exit code = main return
cargo run -- ast corpus/13_banglish_program.prr
cargo run -- compare corpus --pirbaba /path/to/pirbaba   # differential run
cargo run -- cert-verify prog.borrow-cert
```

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

- Widen the subset (async model, dyn, full std surface, module splicing)
- Codegen comparison (reference IR vs Pirbaba output behaviour at scale)
- Borrow-certificate proof: full model re-check once the format/digest spec is documented
- Differential fuzzing at scale (generated programs, both compilers, divergence classification)
