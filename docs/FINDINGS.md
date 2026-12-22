# Differential findings (Phase 1 + Phase 2)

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

## Phase 2 results (CI 50981002025, Pirbaba 0.12.0)

Corpus grew 38 -> 65 programs (48 accept+run, 15 reject, 2
segfault-contrast): **56 agree, 7 diverge, 2 contrast**.
Differential fuzz (seed 20261222, count 300): **300 agree, 0
pirbaba-bug-candidate, 0 ref-bug** in 32.7s. Parser fuzz: 5000
mutated inputs, no reference panic. Unit tests: 66 passed.
Borrow cert: real corpus-20 cert verifies (exit 42, loans 0);
count/header tampering rejected (exit 1).

REF-1 minimisation probes (Phase 2):
- `ref1_two_types.prr` (two enum types, one qualified match each):
  reference 42, Pirbaba 3 — REF-1 generalises beyond one enum type.
- `ref1_same_var_twice.prr`: both reject (enum move semantics) —
  agree; the trigger needs two distinct enum values.
- `ref1_match_expr.prr` / `ref1_second_in_fn.prr`: see REF-7.

New findings:
- **REF-5 (release/spec skew candidate)**: `corpus/41_string_depth.prr`
  — reference runs exit 42, Pirbaba 0.12.0 rejects. The string-depth
  surface (string_init/push_byte/eq_str/byte/byte_at/char_count/
  char_at/str_char_count/utf8_valid/pop_byte/clear/push_char/free)
  is documented in the current LANGUAGE.md/std tree, which also
  describes 0.13-dev; which function(s) 0.12.0 lacks is unisolated.
  Creator-side: confirm the 0.12 std surface or accept as 0.13-only.
- **REF-6 (release/spec skew candidate)**: `corpus/46_unicode_std.prr`
  — same shape for the unicode surface (unicode_is_*/to_*/utf8_len/
  version, str_lowercase/uppercase): reference 42, 0.12.0 rejects,
  unisolated which function(s).
- **REF-7 (spec ambiguity)**: match as a value expression
  (`let x: i64 = match a { ... };`, `ref1_match_expr.prr`) and an
  enum-typed function parameter matched in the helper
  (`ref1_second_in_fn.prr`) are accepted+run by the reference and
  rejected by Pirbaba 0.12.0. Either the reference over-accepts
  beyond the language, or 0.12.0 under-accepts documented shapes;
  LANGUAGE.md does not settle match-as-expression. Creator ruling
  needed; reference keeps accepting until ruled.
