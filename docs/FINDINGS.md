# Differential findings (Phase 1)

Corpus vs released Pirbaba 0.12.0 (checksum-verified tarball, CI).
Classification: Pirbaba bug / reference bug / spec ambiguity / corpus bug.
Fixed items stay listed so the classification trail is auditable.

## Open

- **REF-1 (Pirbaba bug candidate)**: `corpus/23_match_wildcard.prr` —
  two enum matches with wildcard arms. Reference (and hand-computed
  expectation) exit 42; Pirbaba 0.12.0 exits 3, as if both wildcard
  arms were taken (1 + 2). Qualified (`Colour::Green`) and bare
  (`Green`) variant patterns both show it. Probe results (CI
  50976804548): single match with wildcard agrees (42); two matches
  with qualified patterns and no wildcard also diverge (exit 3) —
  so the trigger is the second qualified-pattern enum match (or two
  enum variables), not the wildcard. `09_enums_match.prr` (bare
  patterns, payload variant, two matches) agrees. Needs creator-side
  isolation; may already be fixed in unreleased 0.13-dev.
- **REF-2 (spec ambiguity)**: compound assignment (`total += 14`)
  is rejected by Pirbaba 0.12.0; LANGUAGE.md mentions compound
  assignment only negatively (CL27 `out += 1` unsupported). Corpus
  rewritten to plain assignment.
- **REF-3 (spec ambiguity)**: array element assignment `a[4] = 24`
  and repeat literal `[3; 4]` in one program were rejected by
  0.12.0 (index assignment is documented for `&mut [T]` slices;
  repeat literal is documented as `[0; N]`). Corpus rewritten;
  which of the two shapes was rejected is unisolated.
- **REF-4 (certificate format)**: `--borrow-cert` sidecar format is
  undocumented in LANGUAGE.md/SOUNDNESS.md. Observed 0.12.0 output:
  `pirbaba-borrow-cert 1` / `compiler stage1` /
  `end loans <n> invalidations <n> joins <n> digest <n>`, plus fact
  lines when loans exist. Phase 2 update: the full model re-check
  is implemented (`src/cert.rs`, [CERT.md](CERT.md)) from the
  product checker's header/parser — the de facto spec per
  SPEC_NOTES §4.1 — including digest, caps, closure, error rule,
  and join LUB, with synthetic tamper tests and CI tamper checks on
  the real corpus-20 cert. Still owed by the creator side: the
  published grammar/digest, cert/checker/compiler versioning, the
  name-hash function, join-field and live-completeness semantics,
  and golden sample certs (full list in CERT.md). Until then the
  grammar is checker-derived, not sample-observed.

## Segfault contrast (named cases)

- `segfault_cl30_macro.prr` (macro body with `let` + `use std;`):
  reference accepts and runs exit 7; Pirbaba 0.12.0 **rejects
  cleanly** on this exact shape — no segfault reproduced. CL30's
  segfault needs the original repro shape from the clap work.
- `segfault_cl48_outparam.prr` (`*p = v` through `&mut i64`):
  both run exit 42 — no segfault on this shape in 0.12.0. CL48 was
  observed inside a large library (template help render), not in
  isolation; creator chat is isolating it.

## Fixed during Phase 1 (reference bugs)

- Bare capitalised match patterns (`Stop`, `Wait`) were parsed as
  bindings matching anything; now variant constructors. This also
  made non-exhaustive match detection work for bare variants.
- `&mut self` field assignment rejected as immutable-`self` write.
- Generic type parameters (`T`) failed argument type checking;
  now erased/compatible, while one-letter struct names remain
  move-checked.
- Return/break/continue inside if/match/block expressions did not
  propagate to the enclosing function/loop.
- `?` on Err/None trapped instead of early-returning.
