# Borrow certificate format and verifier

`pirbaba-ref cert-verify <file.borrow-cert>` independently re-checks
the sidecar Pirbaba writes for `--borrow-cert`
(`--dhar-shakkhor` / `--ধার-স্বাক্ষর`). Exit codes mirror the product
checker (`tools/borrow_cert_check.prr` in the Pirbaba repo):
**42 = valid, 1 = invalid** (reasons on stderr, one `invalid: ...`
line each), **2 = usage/IO error**.

## Provenance — read this first

This repo contains **no captured fact-bearing sample cert**. What is
directly observed from released Pirbaba 0.12.0 output is only:

```
pirbaba-borrow-cert 1
compiler stage1
end loans <n> invalidations <n> joins <n> digest <n>
```

plus the fact that fact lines appear when loans exist. The fact-line
grammar, digest, caps, and model rules below come from the product
checker's header and parser, which `docs/SPEC_NOTES.md` §4.1 already
records as the de facto format spec (the format is not specified in
`LANGUAGE.md`/`SOUNDNESS.md` — that is finding REF-4). The verifier
is an independent Rust re-implementation of those semantics: it aims
to accept exactly what `borrow_cert_check.prr` accepts, including
its tolerances and quirks, so the two checkers can be differentially
fed the same valid, mutated, and truncated certs.

The one live check that the 0.12.0 *emitter* and this grammar agree
is CI: it builds `corpus/20_references_borrow.prr` with the pinned,
checksum-verified 0.12.0 binary and `--borrow-cert`, verifies the
sidecar here (must exit 42), and verifies two tampered copies
(changed end-line count, changed header version; must exit 1).
Synthetic tamper cases are unit tests in `src/cert.rs`, covered by
`cargo test`.

## Format (as specified by the checker)

Line-oriented text. Tokens are separated by space/tab/CR. Empty
lines are invalid; unknown lines are invalid; nothing may follow
the end line. Numbers are signed decimal with optional `-` (no
`+`); leading zeros and `-0` are accepted, mirroring the checker.

```
pirbaba-borrow-cert 1
compiler stage0|stage1
<fact lines, any order>
end loans <n> invalidations <n> joins <n> digest <n>
```

Fact lines:

| Line | Meaning |
|---|---|
| `loan <seq> holder <hash> target <hash> kind <0\|1> field <n>` | A loan. Kind 0 = shared, 1 = mut. Field -1 = whole place, ≥ 0 = that (top-level) field. Holder/target are opaque name hashes. |
| `contains <origin-hash> <loan-seq>` | Origin contains the loan. |
| `outlives <origin-hash> <origin-hash>` | First origin outlives the second. |
| `invalidate <seq> target <hash> action <0\|1\|2> field <n>` | An invalidating access. Action 0 = write, 1 = borrow-shared, 2 = borrow-mut. Field as for loans. |
| `live <loan-seq> <invalidate-seq> <0\|1>` | The compiler's live decision for that loan at that invalidation. |
| `join <seq> a <moved shared mut mask> b <moved shared mut mask> r <moved shared mut mask>` | A CFG join: two arm states and the joined result. `moved` is 0/1; the rest are non-negative. |
| `truncated 1` | The emitter hit its fact cap. Always invalid: the cert is incomplete. |

Digest: `d = 5381; d = (d * 31 + byte) % 2147483647` over **all
bytes before the end line** (header, compiler, and fact lines,
including their newlines). It detects truncation/corruption; it is
not cryptographic and does not prevent forgery — the model rules
below are the actual check.

Caps (a larger cert is invalid, "cert too large"): file 4 MiB;
8192 loans / invalidations / joins; 32768 contains / outlives;
65536 live facts; 1024 origins; loans × invalidations ≤ 8388608.
Sequence numbers are unique and contiguous per category, and may
be 0- or 1-based (the checker tolerates both; which one the
emitter chooses is not documented — see REF-4 list).

## What is verified (model re-check, not just structure)

1. Header (exact version `1`), compiler line (`stage0`/`stage1`),
   fact-line grammar and number ranges, caps, no empty/unknown
   lines, end line present and last.
2. End-line counts equal the fact counts; digest recomputes.
3. Sequence uniqueness/contiguity per category (0- or 1-based).
4. Every loan has a `contains(holder, loan)` fact and an
   `outlives(holder, target)` fact. The outlives requirement is
   checked against the *base* facts plus reflexivity (so
   holder == target needs no fact, but a merely transitive path
   does not satisfy it) — mirroring the product checker.
5. Outlives transitive closure; derived contains
   (A contains L, A outlives B ⇒ B derived-contains L).
6. Live facts reference known loans/invalidations and never
   contradict each other for the same pair.
7. **Error rule:** no loan asserted live at an invalidation
   conflicts with it. Conflict matrix, only when fields overlap
   (either is -1, or the same field): write conflicts any live
   loan on the target; borrow-shared conflicts a live mut loan;
   borrow-mut conflicts any live loan. Disjoint top-level fields
   never conflict.
8. **Closure vs live:** an origin that is the *only* contains
   origin of a loan live at an invalidation is itself live there;
   every loan it derived-contains must then be live there too — a
   `live ... 0` fact for such a loan, or a conflicting invalidation
   with no live fact, is a contradiction.
9. **Join LUB:** result `moved` = OR of arms, `shared`/`mut` =
   max of arms, `mask` = bitwise OR of arms (low 62 bits, mirroring
   the product checker's OR loop).

## What is *not* verified / structural-only limits

- **Absent live facts are unasserted, not "dead".** The checker
  does not require a `live` fact for every loan × invalidation
  pair; absence is only contradicted via rule 8. A cert that omits
  live facts wholesale passes the error rule vacuously. Whether
  the emitter guarantees completeness is undocumented (REF-4).
- **Hashes are opaque.** Holder/target/origin identity is hash
  equality only; the name-hash function, its width, and collision
  behaviour are not specified, so two distinct places with equal
  hashes are indistinguishable here (and in the product checker).
- **No link to source or binary.** Nothing ties a cert to the
  program it was extracted from: no source hash, no output hash.
  A valid cert for program A says nothing about program B.
- **Fact extraction is trusted.** This verifies the facts are
  internally consistent under the Polonius-style rules; it cannot
  detect facts the compiler failed to emit (beyond the
  contains/outlives completeness rules above), nor a compiler that
  emits a self-consistent but incomplete fact set.
- Join `shared`/`mut`/`mask` meanings are inferred from the
  checker's LUB code (moved/shared/mut/mask, in that order); the
  emitter side is not documented.

## REF-4: what creator-side spec is still needed

1. Publish the fact-line grammar and digest in `LANGUAGE.md` /
   `SOUNDNESS.md`, not only in the checker source.
2. A versioning statement tying cert format version, checker, and
   compiler releases together (which compiler versions emit cert
   version 1, and when the version bumps).
3. The holder/target name-hash function, width, and collision
   policy; whether hashes are stable across runs/compilers.
4. Join field meanings/order from the emitter side, and the mask
   bit assignment (which bit is which field/move state).
5. Sequence-base choice of the emitter (0- or 1-based), and fact
   ordering guarantees, if any.
6. Live-fact completeness: must the emitter assert live/dead for
   every loan × invalidation pair, or only some? If only some,
   which — this decides how strong rule 7 really is.
7. `truncated 1` emitter semantics: which cap triggers it, and
   whether a truncated cert can still be emitted with a matching
   digest/counts.
8. Differences, if any, between `stage0` and `stage1` certs.
9. Golden sample certs in the product repo (including a
   fact-bearing one) so third-party verifiers can pin the format
   without reverse-reading the checker.
10. Whether the cert should bind to source/output (hashes) so a
    cert cannot be replayed against a different program.
