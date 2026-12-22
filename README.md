# pirbaba-ref

The Pirbaba compiler, being rewritten in Rust — product compiler
by owner ruling, **not yet at parity**.

On 2026-12-22 the owner ruled: "Assembly code bad diye bootstrap
rust diye rewrite koro", and then chose explicitly: **"Rust
compiler-i product, assembly bad"** — this Rust compiler is the
Pirbaba product and the assembly direction is retired. That
reverses this repository's original charter ("oracle and verifier,
not a replacement"); the oracle work becomes the migration method
instead of the destination:

1. **Differential testing stays the bar** — the same corpus
   programs run through released assembly Pirbaba (v0.12.0,
   checksum-verified in CI) and through this compiler; every
   divergence is classified as an assembly-compiler bug, a Rust
   compiler bug, or a spec ambiguity for the owner to rule on.
2. **The assembly compiler is frozen, not deleted** — no new
   features there; it remains the reference/oracle and the
   installable compiler until the parity gates pass. Deleting the
   only complete implementation before parity would destroy the
   baseline this migration is measured against.
3. **Borrow-certificate verification** carries over unchanged —
   independently re-check `--borrow-cert` sidecars.

Architecture: Rust frontend (lexer/parser/checker) → typed
reference IR → transitional C11 backend emitted from the IR and
compiled with the system `cc` → a native backend later, behind
its own gate. The full ledger — parity gate table with current
state and measurable exit criteria (language corpus, the
1635-case suite, std surface, CLI, registry/prebuilt, LSP,
targets, consumer re-pins, fresh install, speed, compile time),
sequencing, and explicit non-claims — is in
[docs/MIGRATION.md](docs/MIGRATION.md). Read it before believing
any completeness claim: **this compiler does not yet have parity
with released Pirbaba, does not yet cover the full std, and
building with it currently requires a system C compiler.**

## Coverage (honest subset, Phase 2)

| Area | State |
|---|---|
| Lexer | Trilingual keywords (EN = Bangla = Banglish, normalised), Bangla identifiers and digits, strings/chars with escapes, comments |
| Parser | Core subset: fn/struct/enum/trait/impl, generics (erased), let/if/while/for/match, closures, defer, macros (simple `() => { ... }` rule only), async fn/await, `&dyn Trait`, use/mod with aliases |
| Checker | Name resolution, core type checking, move checking, shared-XOR-mut borrow model (statement-granularity last-use liveness; no CFG joins, no lifetime solving, trait bounds unverified), async scalar/await rules, dyn coercion + object safety, duplicate-name (splice collision) diagnosis |
| Interpreter | Tree-walking, deterministic, step/depth limited; traps mirror exit-101 semantics; std subset stubs (print family, String/Vec basics, wrapping/checked arithmetic, parse helpers); lazy futures + FIFO spawn queue driven at block_on/await/yield/sleep/select points, deep cancellation, drop-cancel, dyn vtable dispatch |
| Modules | Splice imports relative to the importing file (search: importing dir, dir/std, cwd/std, dir/../std, vendor fallback), dedup by canonical path, cycle-safe, namespace/item rename aliases; `use std;` resolves to the stub surface, not the product std tree |
| Reference IR (Phase 2) | Typed basic-block IR + AST lowering + IR interpreter (`src/ir.rs`); behaviour equality (stdout/exit/trap) vs the tree-walking interpreter asserted over the corpus in tests; design/limits in [docs/IR.md](docs/IR.md) |
| Native build (migration slice, CI-verified 2026-12-22) | C11 emission from the IR (`src/codegen_c.rs`, `emit_c`) + system `cc` via the `build` command; subset only — outside it, a diagnostic, never a silent stub. Design background in [docs/CODEGEN_DESIGN.md](docs/CODEGEN_DESIGN.md) (written when codegen was deferred; the deferral's last condition, an owner ruling, is what changed). CI runs a native-build differential: compiled stdout/exit vs interpreter stdout/exit on 30 named corpus cases (arithmetic..banglish_std, incl. vec/map/box/math depth); CI run 50988960739 green |
| Differential harness | `compare` subcommand vs a released Pirbaba binary: accept/reject, stdout, exit code, signals |
| Borrow certificate | Full verifier: fact grammar, digest, caps, seq contiguity, contains/outlives closure, error rule, join LUB, tamper tests — semantics from the product checker (de facto spec, REF-4); see [docs/CERT.md](docs/CERT.md). Exit 42 valid / 1 invalid / 2 usage-IO, mirroring the product checker |

Phase 2 widened the subset with the async model, dyn
dispatch, and module splicing above; the exact scheduling model and
every known fidelity limit are in
[docs/ASYNC_DYN_MODULES.md](docs/ASYNC_DYN_MODULES.md), and shapes
that may postdate Pirbaba 0.12.0 live in `corpus-probes/` outside
the compare set.

Not covered: threads, raw pointers/syscalls (unsafe builtins), full std (net/TLS/SQLite/JSON/HTTP/regex), LSP, package manager/registry, non-host targets, most of the product CLI. Codegen covers a subset only (row above). Programs using uncovered surface are rejected or stubbed with a diagnostic — never silently mis-run, and the compiler never panics on bad input (parser fuzz cases are in the test suite). The gate-by-gate account is [docs/MIGRATION.md](docs/MIGRATION.md).

Phase 2 also widens the std surface in checker + interpreter from one shared model (`src/stdmodel.rs`): Vec/String/Map/Box/Cell depth, math, deterministic-test-env, real-filesystem file IO, unicode basics, trilingual std spellings. Per-function fidelity (real/stub/diagnostic) is in [docs/STD_FIDELITY.md](docs/STD_FIDELITY.md); uncertain semantics are probes in `corpus-probes/`, not corpus cases. net/TLS/SQLite/JSON/HTTP/regex/threads remain explicit diagnostics.

Spec extraction notes, including every ambiguity found: [docs/SPEC_NOTES.md](docs/SPEC_NOTES.md).

## Usage

```sh
cargo run -- build corpus/01_arithmetic.prr -o /tmp/prog  # native executable via C11 + cc (subset)
cargo run -- version
cargo run -- help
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

Verification is CI-only (GitHub Actions: fmt, clippy `-D warnings`, tests, release build, native-build differential on a corpus subset, differential corpus against checksum-verified Pirbaba v0.12.0). No Python anywhere in this repo.

## Corpus

`corpus/` holds fresh differential programs: accept+run core cases in all three languages, reject cases (type mismatch, immutable assign, use-after-move, borrow conflict, unknown name, wrong arg count, non-exhaustive match, reserved binding), and named segfault-contrast cases (`segfault_cl30_macro.prr`, `segfault_cl48_outparam.prr`) where the reference must diagnose/run cleanly regardless of what released Pirbaba does. See [corpus/README.md](corpus/README.md).

## Results (CI-verified)

Phase 1 corpus (38 programs) vs checksum-verified Pirbaba v0.12.0:
34 agree, 2 diverge, 2 segfault-contrast.

Phase 2 (CI 50981002025): corpus 65 programs — **56 agree,
7 diverge, 2 contrast**; differential fuzz seed 20261222 count 300
— **300 agree, 0 divergences**; parser fuzz 5000 mutated inputs,
no reference panic; 66 unit tests pass; real borrow cert verifies
(exit 42), tampered certs reject (exit 1). Divergences are
classified in [docs/FINDINGS.md](docs/FINDINGS.md): REF-1
(second qualified-pattern enum match, now also across two enum
types), REF-5/REF-6 (string/unicode std surface documented but
rejected by 0.12.0 — release/spec skew), REF-7 (match-as-value and
enum-parameter shapes). Measured corpus only — no universal
equivalence claim.

## Migration gates (next)

The full parity gate table and sequencing are in
[docs/MIGRATION.md](docs/MIGRATION.md). Immediate items, in order:

- Native-build slice green in CI: C11 backend + `build` command,
  compiled-vs-interpreter differential on the named corpus subset;
  then widen the codegen subset only with differential coverage
- Compare against Pirbaba 0.13 when released: re-check REF-1,
  REF-5/REF-6 (std surface), REF-7, CL30/CL48 shapes
- Port/drive the full 1635-case pirbaba-lang suite against this
  compiler; differential fuzz deep runs (count 2000
  workflow_dispatch) and generator shapes for async/dyn/modules/
  std depth
- IR widening: Phase 2 std builtins, dyn value/coercion model,
  async future/task model — each widening lands in the compiled
  path too, not only the interpreter
- Borrow-certificate generation parity plus a published format
  spec (REF-4 list in [docs/CERT.md](docs/CERT.md)) and
  mutated-cert differential fuzzing vs the assembly checker
- Threads/raw-pointer/unsafe-builtin modelling or explicit
  permanent diagnostic, by owner ruling
