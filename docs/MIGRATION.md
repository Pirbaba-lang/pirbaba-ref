# Migration ledger: assembly Pirbaba → Rust Pirbaba

Status: **migration in progress, parity NOT reached.** This document
is the honest ledger for the owner's ruling of 2026-12-22:
"Assembly code bad diye bootstrap rust diye rewrite koro", followed
by the explicit choice **"Rust compiler-i product, assembly bad"** —
the Rust compiler is the Pirbaba product; the assembly direction is
retired. Language, std, and CLI parity, differential testing, and CI
are preserved as the method and the bar.

This replaces the previous charter of this repository ("oracle and
verifier, not a replacement"). The oracle work was not wasted: the
differential harness, corpus, IR, and borrow-certificate verifier
built for it are now the migration's measuring instruments. What
changed is the destination, not the standard of proof.

## Architecture decision

```
.prr source (English = Bangla = Banglish, 1:1:1)
  → Rust frontend: lexer → parser → checker (src/lexer.rs,
    src/parser.rs, src/check.rs, src/stdmodel.rs, src/modules.rs)
  → typed reference IR (src/ir.rs)   [single semantics bottleneck]
  → transitional backend: C11 emission from IR (src/codegen_c.rs,
    emit_c) → system cc → native executable
  → later, behind its own gate: a native backend with no cc
    dependency (design space in docs/CODEGEN_DESIGN.md)
```

Decisions and their reasons:

1. **Rust frontend + checker + IR is the product core.** It already
   exists, is memory-safe, and its behaviour is differentially
   measured against released Pirbaba. The tree-walking interpreter
   (`run`) and IR interpreter (`run-ir`) stay as executable
   semantics references; compiled output must match them.
2. **Transitional C11 backend via `cc`.** Emitting C11 from the IR
   (never from the AST) is the fastest honest route to native
   executables: one translation unit, libc only, checked-arithmetic
   traps and exit-101 trap semantics preserved, anything outside
   the supported subset is a diagnostic at emit time — never a
   silent stub or a miscompile. The cost is explicit: building a
   Pirbaba program currently requires a system C compiler, which
   the assembly compiler did not. That dependency is transitional
   and has its own exit gate (below); it must not be presented as
   the final shape.
3. **Native backend later, behind a gate.** Removing `cc` (direct
   object/ELF emission, or another backend) is a separate phase
   with its own differential proof, taken only after language/std
   parity is close enough that backend work is not chasing a moving
   frontend. No date or design is claimed here.
4. **The assembly compiler is NOT deleted today.** Deleting it now
   would destroy the only complete implementation of the language
   before the Rust compiler reaches parity — std, CLI, registry,
   LSP, and targets below are mostly not yet present here. Until
   the parity gates pass, the assembly compiler is:
   - **frozen**: no new features, no new direction;
   - the **reference/oracle**: released v0.12.0 (checksum-verified
     in CI) is the differential baseline; unreleased 0.13.0-dev
     behaviour is evidence, not the baseline, until released;
   - still the compiler users can actually install and build real
     programs with.
   Retirement of the assembly tree itself (archive vs delete, repo
   and naming cutover) is an owner decision at the cutover gate,
   after parity — not a step taken on the strength of this ruling
   alone.

## Parity gates

"Current state" is as of 2026-12-22. The C11 backend and
`build`/`version`/`help` CLI landed and are CI-verified
(run 50988960739: fmt/clippy/tests/release, native-build
differential 30/30 corpus cases compiled-vs-interpreter,
differential corpus + fuzz 300 vs released v0.12.0, cert
verify). That is a subset slice, not parity. A gate passes only on measured
evidence in CI or a recorded real-machine run — written code does
not count.

| # | Gate | Current state (honest) | Exit criterion (measurable) |
|---|---|---|---|
| 1 | Language corpus differential vs released Pirbaba | Corpus 65 programs vs v0.12.0: 56 agree, 7 diverge, 2 segfault-contrast (REF-1, REF-5/6, REF-7 in docs/FINDINGS.md); differential fuzz 300/300 agree; parser fuzz 5000, no panic | 0 unexplained divergences on the corpus and on a fuzz deep run (count ≥ 2000); every remaining divergence is a classified, owner-ruled spec decision with the spec updated, or a fixed bug. Reject cases agree on accept/reject, not just accept cases on stdout/exit |
| 2 | Full pirbaba-lang test suite ported | Not ported. This repo's 65-case corpus is the only suite; the assembly tree's suite is 1635 cases | All 1635 cases run against the Rust compiler in CI (ported or driven in place), each passing or individually classified as in gate 1; the count is reported per run, and no case is silently skipped |
| 3 | Std surface | Subset modelled in checker+interpreter from one shared model (docs/STD_FIDELITY.md): Vec/String/Map/Box/Cell depth, math, env, file IO, unicode basics, trilingual spellings — a mix of real / stub / diagnostic. net/TLS/SQLite/JSON/HTTP/regex/threads are explicit diagnostics. `use std;` resolves to the stub surface, not the product std tree | Every module in the assembly tree's `std/` is implemented for real in the compiled path (not only interpreted), with differential tests: `alloc`, `box`, `crypto`, `dl`, `ed25519`, `env`, `file`, `fs`, `http`, `io`, `json`, `map`, `math`, `net`, `prlib`, `process`, `regex`, `safety`, `sqlite`, `std`, `string`, `thread`, `tls`, `unicode`, `vec`, `websocket`, `x509` (27 modules). No stub/diagnostic entries remain in the shipped surface except exclusions the owner rules explicitly and the docs name |
| 4 | CLI parity | Present: `check`, `run`, `ast`, `ir`, `run-ir`, `compare`, `cert-verify`, `fuzz`, `parse-fuzz`; `build`, `version`, `help` landing with this change. That is a developer CLI, not the product CLI | The full product command surface works with trilingual spellings (EN = Banglish = Bangla) and matching exit codes/help: bare `pirbaba <input.prr> [output]`, `build`/`run`/`test`/`check`, `fmt`, `lint`, `doc`, `header`, `miri`, registry commands (gate 5), `version`/`-V`/`--version`, `help`/`-h`/`--help`, `lsp`, `completions` (bash/zsh/fish + install), `pirbaba.toml` manifest (name/version/entry/output/link), and build flags `--debug`, `--no-cache`, `--borrow-cert`, `--link`, `--obj`, `--prebuilt=auto\|always\|never`, `--target`, `--target-lib`. Each command has a CI test; help text in all three languages is diffed against the assembly compiler's |
| 5 | Package registry + prebuilt libraries | Absent. Only borrow-certificate *verification* exists; no registry client, no `.prlib`, no signing | `add`/`fetch`/`publish [--prebuilt]`/`update`/`yank`/`unyank`/`inspect`/`extract`/`keygen`/`search`/`info`/`owners` work against the hosted registry, including signed packages and prebuilt-library consumption (`build --prebuilt=... <name>@<version>`) where the consumer does not rebuild the library; proven by publishing and consuming a real package in CI, not only against a local fixture |
| 6 | LSP + editor support | Absent | `pirbaba lsp` serves initialize/diagnostics/hover-or-equivalent over stdio with protocol tests in CI, and the VS Code extension works against the Rust binary (recorded real-editor check) |
| 7 | Targets: arm64 / wasm / windows / macos | Host only (Linux x86_64 in CI), and only for the C-backend subset. Note honestly: the assembly compiler's non-native targets are subset and not run-verified on those platforms either | For each target: `build --target arm64\|wasm\|windows\|macos` produces an artifact that is **run-verified** (real hardware, emulator, or the target's runtime in CI), with stdout/exit matching the host build on the corpus subset. Emitting bytes that nobody ran does not pass this gate, for either compiler |
| 8 | Consumer re-pin proof | No consumer has been built with the Rust compiler. pirbaba-gui, pirbaba-clap, pirbaba-ripgrep, and pirbaba-calculator are all pinned to released assembly Pirbaba (0.12.0) | Each consumer builds and passes its own CI pinned to a Rust-compiler release, with its existing exactness bars intact where they exist (e.g. clap help/completions byte-identity, ripgrep differential vs `rg`). A consumer that needs source changes to build is a parity finding, recorded here, not silently patched around |
| 9 | Fresh-install gate | Absent. The only way to get this compiler is `cargo build` from a checkout | A release artifact installs into a clean HOME/machine with no repo checkout: `pirbaba -h`, shell completions, std discovery, and build+run of a hello program in English, Banglish, and Bangla all pass; checksums published. (This gate exists because the assembly compiler's own install test once caught what its releases had not.) |
| 10 | Speed of compiled programs | Unmeasured. The C backend uses tagged values (`PrValue`-style, per docs/CODEGEN_DESIGN.md), so it is expected to be slower than both gcc -O2 C and assembly-compiled Pirbaba until/unless the IR gains static typing in lowering | Published bench suite (same programs, same machine, repeated runs): geomean and per-bench ratios vs gcc -O2 and vs assembly-compiled Pirbaba, no single-run claims. Proposed bar for owner ratification: geomean within 1.10× of assembly-compiled Pirbaba with every per-bench crossing named; until the owner ratifies a number, the gate is "measured and reported", not "fast" |
| 11 | Compile time | Unmeasured; the `cc` invocation will dominate small programs | Cold and warm build times for the corpus and one consumer (gate 8), reported beside the assembly compiler's on the same machine; proposed bar for owner ratification alongside gate 10. The historical "compile fast as Go" ambition is not claimed until measured |
| 12 | Borrow checker + certificate | Checker subset: move checking, shared-XOR-mut model at statement-granularity last-use liveness; no CFG joins, no lifetime solving, trait bounds unverified. Certificate *verifier* is complete against the de facto format (docs/CERT.md, REF-4); the Rust compiler does not yet *generate* certificates | Checker accepts/rejects agree with the assembly compiler on the ported suite (gate 2) including borrow cases; `--borrow-cert` generation produces sidecars the verifier accepts (exit 42) and tampering rejects (exit 1), differentially against the assembly checker's verdicts; certificate format published as a spec (closes REF-4) |
| 13 | Native backend (cc removal) | Not started; `cc` is required to build | A backend with no system C compiler dependency passes the same native-build differential as the C backend (compiled stdout/exit = interpreter stdout/exit over the corpus, then the ported suite), and gates 7–11 are re-measured on it. Until then every release note states the `cc` requirement plainly |

## Sequencing

Phases are ordered so each one is measured before the next builds
on it; the owner gates each phase transition.

0. **Freeze + ledger** (this document). Assembly compiler frozen as
   oracle; released v0.12.0 stays the differential baseline.
1. **Native-build slice.** C11 emission from IR + `build` CLI;
   CI native-build differential on a named corpus subset (scalar,
   string, struct, enum, closure, defer, Bangla, Banglish cases):
   compiled stdout/exit must equal interpreter stdout/exit. Widen
   the subset only with differential coverage.
2. **Language completeness.** Port/drive the 1635-case suite
   (gate 2), close REF-1/5/6/7 by fix or owner spec ruling,
   complete the checker (gate 12), threads/raw-pointer/unsafe
   modelling or explicit permanent diagnostic by owner ruling.
3. **Std completeness.** Module by module from gate 3's list, in
   the compiled path, each with differential tests; stubs and
   diagnostics shrink to zero or to named owner exclusions.
4. **Product CLI + tooling.** Gate 4 commands, then registry/
   prebuilt (gate 5) and LSP/completions (gate 6).
5. **Targets + consumers + install.** Gates 7, 8, 9. Consumer
   re-pin is the proof that parity is real, not corpus-deep.
6. **Performance + native backend.** Gates 10, 11 measured first;
   gate 13 taken with those numbers in hand.
7. **Cutover.** Only when gates 1–12 pass (13 may be explicitly
   deferred by the owner with the `cc` requirement documented):
   first Rust-compiler release as *the* Pirbaba, naming/repo
   decision, assembly tree archived by owner ruling. Before this
   phase, no release of this repo may be presented as Pirbaba
   itself.

## Explicit non-claims

- **Not parity yet.** As of this ledger the Rust compiler covers a
  measured subset of the language, a stubbed subset of std, and a
  developer CLI. Anyone needing Pirbaba today should use released
  assembly Pirbaba v0.12.0.
- **The `cc` dependency is transitional and real.** Building with
  the Rust compiler currently needs a system C compiler; the
  single-binary, no-toolchain property of the assembly compiler is
  not preserved until gate 13 passes.
- **Tagged-value performance is unproven.** The C backend mirrors
  the IR's tagged value model; no speed claim vs C, vs the
  assembly compiler, or vs anything else is made until gate 10 is
  measured. Compile time likewise (gate 11).
- **Corpus agreement is not equivalence.** 56/65 agreeing and
  300/300 fuzz agreement measure those programs only. The 1635-case
  suite (gate 2) and consumer re-pins (gate 8) exist precisely
  because corpus numbers overstate completeness.
- **Divergences are findings, not automatically assembly bugs.**
  REF-1/5/6/7 remain classified in docs/FINDINGS.md; migration
  does not retroactively decide them. Where the Rust compiler
  becomes the product, the owner ruling on each divergence becomes
  the spec.
- **No Python** is introduced anywhere in this migration, per the
  standing rule for Pirbaba repos.
