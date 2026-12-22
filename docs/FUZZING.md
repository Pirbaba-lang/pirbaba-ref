# Differential fuzzing (Phase 2)

Seeded generated programs run through both compilers — the Rust
reference (check + interpret, in-process) and released Pirbaba
(build + run, subprocess with timeouts) — comparing accept/reject,
stdout, exit code (low byte), and signals. Implementation:
`src/fuzzgen.rs` (generator, classifier, parser mutator) plus the
`fuzz` / `parse-fuzz` subcommands in `src/main.rs`.

## Commands

```sh
# Differential run (CI default shape)
pirbaba-ref fuzz --seed 20261222 --count 300 --pirbaba /path/to/pirbaba --out fuzz-out

# Deep run (manual / workflow_dispatch fuzz-count=2000)
pirbaba-ref fuzz --seed 20261222 --count 2000 --pirbaba /path/to/pirbaba --out fuzz-out

# Reference-only sanity (no Pirbaba binary): generated-valid must be
# accepted, generated-invalid rejected; any mismatch exits 1.
pirbaba-ref fuzz --seed 1 --count 1000

# Parser fuzz: mutated corpus files + token soup + random bytes
# through lexer/parser/checker/interpreter. Exits 1 on any panic.
pirbaba-ref parse-fuzz --seed 20261222 --count 5000 --corpus corpus
```

Options: `--build-timeout-secs` (default 10), `--run-timeout-secs`
(default 5), `--strict` (exit 1 on any divergence; for manual runs
after known findings are fixed).

## Generator design

Deterministic in `(seed, index)`; program *i* does not depend on
batch size. Slot `index % 16` picks the shape, so any count ≥ 16
covers every shape with ~25% invalid variants, whatever the seed:

- Valid (12): `arith` (bounded expression trees, bitwise/shifts,
  exact-fraction f64), `loops` (nested while, break/continue,
  if/else-if chains), `recursion`, `struct_impl` (methods, `&self` /
  `&mut self`), `enum_match` (payload/unit variants, qualified
  patterns, optional wildcard; half the time a second match — the
  REF-1 shape, see `docs/FINDINGS.md`), `strings_std` (`use std`,
  println/println_i64, `&str` len, optional defer), `vec_array`
  (Vec push/get/len/free + array index loop), `borrows` (`&`/`&mut`
  out-parameters, sequential reborrows), `closure_tuple_option`,
  `banglish` (kaj/mul/dhoro bodlano/jotokkhon/jodi/ferot),
  `generics`, `result_question` (`?` propagation).
- Invalid (7, rotated): type mismatch, use-after-move, borrow
  conflict, unknown name, wrong arg count, non-exhaustive match,
  immutable assignment — each a single fault in an otherwise valid
  program, modelled on the corpus reject cases.

Valid programs are deterministic and bounded by construction: small
literal loop bounds and recursion depth, non-zero literal divisors,
small shifts, expression magnitudes tracked during generation (no
i64 overflow, no traps), no input/env/time, exit codes normalised
to `0..=200` so OS 8-bit truncation cannot hide a divergence.
Known spec ambiguities are avoided (REF-2 compound assignment,
REF-3 index assignment / repeat literals) so divergences point at
behaviour. Each source starts with
`// fuzz seed=… index=… shape=… expect=run|reject`.

## Classification

Every program lands in exactly one class; the generator's
expectation breaks accept/reject ties:

| Class | Meaning |
|---|---|
| `agree` | Same accept/reject; if accepted, same exit byte and stdout |
| `pirbaba-bug-candidate` | Pirbaba signal/crash; or Pirbaba contradicts expectation while reference matches it; or both accept a valid program with different exit/stdout |
| `ref-bug` | Reference panicked, or reference contradicts expectation while Pirbaba matches it |
| `spec-ambiguity` | Both sides agree with each other but contradict the generator (undocumented corner, or generator bug) — human triage |
| `timeout` | Either side exceeded its timeout (side named in the reason) |

Summary prints counts per class, divergences by shape (so a known
finding like REF-1 in `enum_match` is separable from new ones), and
writes one repro pair per divergence into `--out`:
`seed<S>-<index>-<shape>-<class>.prr` (the program) plus a `.txt`
sidecar (class, reason, both outcomes, stdout, reproduce line).

## CI policy and cost

CI runs `parse-fuzz --count 5000` (in-process, seconds) and
`fuzz --count 300` against checksum-verified Pirbaba 0.12.0, and
uploads `fuzz-out/` as the `fuzz-divergences` artifact.

The fuzz step is **report-only**: Pirbaba divergences are findings
for `docs/FINDINGS.md` and the creator chat, not a permanently red
CI. It exits non-zero only on the `ref-bug` class (reference panic
or reference contradicting the generator while Pirbaba agrees with
it) — that is this repo's own bug. `--strict` flips the policy for
manual runs once known findings are closed.

Cost is dominated by one `pirbaba build` per program (released
0.12.0 has no batch-compile mode); the reference side is
in-process and negligible. Assuming ~0.2–1.0 s per build on a CI
runner, count=300 is ~1–5 minutes and count=2000 (workflow_dispatch
input `fuzz-count`, or local) is ~7–35 minutes. If measured build
time breaks that assumption, lower the CI count — do not weaken
classification to compensate.

## Parser fuzz

`mutate(seed, index, corpus_seeds)` applies 1–4 seeded operations
(byte flip, truncate, fragment insert, span delete/duplicate/
replace) to a corpus program, or emits token soup / random bytes
(1 in 8). Inputs are capped at 8 KiB and fed through
lexer/parser/checker/interpreter under `catch_unwind`; the
interpreter's existing step/depth limits bound execution. Any
panic is a ref bug and fails the run with the input printed.
Fixed-seed unit tests (`parser_fuzz_never_panics_fixed_seeds`,
3 seeds × 2000 + 1000 no-seed) guard this in `cargo test`.

Known limit: the reference pipeline takes `&str`, so raw bytes are
decoded lossily (invalid UTF-8 → U+FFFD) before lexing. A future
byte-oriented lexer entry point should fuzz the raw bytes directly.

## Triage workflow

1. Download the `fuzz-divergences` artifact (or read the CI summary).
2. Group by shape/class; minimise one repro per group by hand.
3. Record confirmed items in `docs/FINDINGS.md` with the next REF-n
   id and send Pirbaba-side candidates to the creator chat with the
   repro file. Reference-side items get a regression test here.
4. Once a class/shape is expected-clean, use `--strict` manual runs
   (or a new seed) to prove it stays clean.
