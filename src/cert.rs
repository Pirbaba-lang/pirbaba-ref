//! Borrow-certificate verifier (Phase 2 depth).
//!
//! Pirbaba's `--borrow-cert` writes `<output>.borrow-cert`: loan facts
//! (holder/target name hashes, kind, field), contains/outlives facts,
//! invalidation facts with the compiler's live decision per loan, CFG
//! join facts, counts and a digest.
//!
//! Provenance, honestly: this repo holds no captured fact-bearing
//! sample cert. The grammar and model rules below come from the
//! product checker's header and parser (`tools/borrow_cert_check.prr`
//! in the Pirbaba repo), which `docs/SPEC_NOTES.md` section 4.1
//! already records as the de facto format spec, plus the observed
//! 0.12.0 header/compiler/end lines. This verifier therefore aims to
//! accept exactly what that checker accepts — same caps, same
//! 0-or-1-based sequence tolerance, same digest, same error rule,
//! outlives/contains closure, and join LUB — re-implemented
//! independently in Rust. Whether the 0.12.0 emitter and the checker
//! agree on every fact shape is exactly what CI checks by generating
//! a cert from `corpus/20_references_borrow.prr` and verifying it
//! here. Remaining creator-side spec needs are listed in
//! `docs/CERT.md` (REF-4).
//!
//! Malformed input never panics: every number is range-checked,
//! every table is capped before allocation proportional to it, and
//! model checks only run on a cleanly parsed cert.

use std::collections::{BTreeMap, BTreeSet};

/// Caps mirrored from the product checker; a larger cert is invalid
/// ("cert too large"), not truncated-and-accepted.
const FILE_CAP: usize = 4 * 1024 * 1024;
const CAP_LOANS: usize = 8192;
const CAP_INVALIDATIONS: usize = 8192;
const CAP_JOINS: usize = 8192;
const CAP_CONTAINS: usize = 32768;
const CAP_OUTLIVES: usize = 32768;
const CAP_LIVE: usize = 65536;
const CAP_ORIGINS: usize = 1024;
const CAP_LOAN_X_INVALIDATION: usize = 8_388_608;
const FIELD_MAX: i64 = 1_000_000;
const DIGEST_MOD: i64 = 2_147_483_647;

#[derive(Debug, Clone, Default)]
pub struct CertReport {
    /// Total lines seen (empty lines included; they are invalid).
    pub lines: usize,
    /// First-token category counts, for diagnostics.
    pub categories: BTreeMap<String, usize>,
    pub has_digest_line: bool,
    /// `stage0` / `stage1` when the compiler line parsed.
    pub compiler: Option<String>,
    /// Fact counts actually present in the cert.
    pub loans: usize,
    pub invalidations: usize,
    pub joins: usize,
    /// True only when the end-line digest was recomputed and matched.
    pub digest_ok: bool,
    /// Empty means valid. Parse problems suppress model checks, so a
    /// tampered cert reports the first layer that catches it.
    pub problems: Vec<String>,
}

impl CertReport {
    pub fn is_valid(&self) -> bool {
        self.problems.is_empty()
    }
}

/// The cert digest: `d = 5381; d = (d * 31 + byte) % 2147483647`
/// over all bytes before the end line. Not cryptographic — it
/// detects truncation/corruption, not forgery.
pub fn cert_digest(bytes: &[u8]) -> i64 {
    let mut d: i64 = 5381;
    for &b in bytes {
        d = (d * 31 + i64::from(b)) % DIGEST_MOD;
    }
    d
}

#[derive(Debug, Clone, Copy)]
struct Loan {
    seq: i64,
    holder: i64,
    target: i64,
    kind: i64, // 0 = shared, 1 = mut
    field: i64,
}

#[derive(Debug, Clone, Copy)]
struct Invalidation {
    seq: i64,
    target: i64,
    action: i64, // 0 = write, 1 = borrow-shared, 2 = borrow-mut
    field: i64,
}

#[derive(Debug, Clone, Copy)]
struct Join {
    seq: i64,
    a: [i64; 4], // moved, shared, mut, mask
    b: [i64; 4],
    r: [i64; 4],
}

#[derive(Debug, Clone, Copy)]
struct EndLine {
    loans: i64,
    invalidations: i64,
    joins: i64,
    digest: i64,
    /// Byte offset of the end line's first byte; the digest covers
    /// every byte before it.
    start: usize,
}

#[derive(Debug, Default)]
struct Parsed {
    loans: Vec<Loan>,
    invalidations: Vec<Invalidation>,
    joins: Vec<Join>,
    contains: Vec<(i64, i64)>,  // (origin hash, loan seq)
    outlives: Vec<(i64, i64)>,  // (origin hash, origin hash)
    live: Vec<(i64, i64, i64)>, // (loan seq, invalidation seq, 0/1)
    end: Option<EndLine>,
}

/// Signed decimal exactly as the product checker tokenises it:
/// optional `-`, digits only (no `+`), magnitude at most `i64::MAX`.
/// Leading zeros and `-0` are accepted, mirroring the checker.
fn parse_i64(tok: &str) -> Option<i64> {
    let bytes = tok.as_bytes();
    let (neg, digits) = match bytes.split_first() {
        Some((b'-', rest)) => (true, rest),
        _ => (false, bytes),
    };
    if digits.is_empty() || !digits.iter().all(|d| d.is_ascii_digit()) {
        return None;
    }
    let mut v: i128 = 0;
    for &d in digits {
        v = v * 10 + i128::from(d - b'0');
        if v > i128::from(i64::MAX) {
            return None;
        }
    }
    let v = i64::try_from(v).ok()?;
    Some(if neg { -v } else { v })
}

fn num_range(tok: &str, lo: i64, hi: i64) -> Option<i64> {
    parse_i64(tok).filter(|v| *v >= lo && *v <= hi)
}

fn seq_range(tok: &str, cap: usize) -> Option<i64> {
    num_range(tok, 0, i64::try_from(cap).unwrap_or(i64::MAX))
}

pub fn verify_cert(text: &str) -> CertReport {
    let mut report = CertReport::default();
    if text.len() > FILE_CAP {
        report.problems.push("cert too large: file".to_string());
        return report;
    }
    let mut parsed = Parsed::default();
    let mut seen_end = false;
    let mut offset = 0usize;
    for (line_idx, raw) in text.split_inclusive('\n').enumerate() {
        let line_start = offset;
        offset += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw);
        report.lines += 1;
        let line_no = line_idx + 1;
        // The checker separates tokens on space/tab/CR only.
        let tokens: Vec<&str> = line
            .split([' ', '\t', '\r'])
            .filter(|t| !t.is_empty())
            .collect();
        if let Some(first) = tokens.first() {
            *report.categories.entry((*first).to_string()).or_insert(0) += 1;
        }
        if tokens.is_empty() {
            report.problems.push(format!("line {line_no}: empty line"));
            continue;
        }
        if seen_end {
            report
                .problems
                .push(format!("line {line_no}: content after end line"));
            continue;
        }
        match line_idx {
            0 => {
                if tokens.len() != 2 || tokens[0] != "pirbaba-borrow-cert" {
                    report
                        .problems
                        .push(format!("line {line_no}: bad header line"));
                } else if tokens[1] != "1" {
                    report
                        .problems
                        .push(format!("line {line_no}: unsupported cert version"));
                }
            }
            1 => {
                if tokens.len() != 2 || tokens[0] != "compiler" {
                    report
                        .problems
                        .push(format!("line {line_no}: bad compiler line"));
                } else if tokens[1] == "stage0" || tokens[1] == "stage1" {
                    report.compiler = Some(tokens[1].to_string());
                } else {
                    report
                        .problems
                        .push(format!("line {line_no}: unknown compiler in cert"));
                }
            }
            _ => parse_fact(
                &tokens,
                line_no,
                line_start,
                &mut parsed,
                &mut seen_end,
                &mut report,
            ),
        }
    }
    report.loans = parsed.loans.len();
    report.invalidations = parsed.invalidations.len();
    report.joins = parsed.joins.len();
    report.has_digest_line = parsed.end.is_some();
    if report.lines == 0 {
        report
            .problems
            .push("truncated cert: empty file".to_string());
        return report;
    }
    if parsed.end.is_none() {
        report
            .problems
            .push("truncated cert: missing end line".to_string());
    }
    if !report.problems.is_empty() {
        return report;
    }
    // Clean parse implies the end line is present.
    if let Some(end) = parsed.end {
        check_model(text, &parsed, end, &mut report);
    }
    report
}

fn bad(report: &mut CertReport, line_no: usize, msg: &str) {
    report.problems.push(format!("line {line_no}: {msg}"));
}

fn parse_fact(
    tokens: &[&str],
    line_no: usize,
    line_start: usize,
    parsed: &mut Parsed,
    seen_end: &mut bool,
    report: &mut CertReport,
) {
    match tokens[0] {
        "loan" => match parse_loan(tokens) {
            Some(loan) if parsed.loans.len() < CAP_LOANS => parsed.loans.push(loan),
            Some(_) => bad(report, line_no, "cert too large: loans"),
            None => bad(report, line_no, "bad loan line"),
        },
        "contains" => match parse_contains(tokens) {
            Some(fact) if parsed.contains.len() < CAP_CONTAINS => parsed.contains.push(fact),
            Some(_) => bad(report, line_no, "cert too large: contains"),
            None => bad(report, line_no, "bad contains line"),
        },
        "outlives" => match parse_outlives(tokens) {
            Some(fact) if parsed.outlives.len() < CAP_OUTLIVES => parsed.outlives.push(fact),
            Some(_) => bad(report, line_no, "cert too large: outlives"),
            None => bad(report, line_no, "bad outlives line"),
        },
        "invalidate" => match parse_invalidate(tokens) {
            Some(inv) if parsed.invalidations.len() < CAP_INVALIDATIONS => {
                parsed.invalidations.push(inv);
            }
            Some(_) => bad(report, line_no, "cert too large: invalidations"),
            None => bad(report, line_no, "bad invalidate line"),
        },
        "live" => match parse_live(tokens) {
            Some(fact) if parsed.live.len() < CAP_LIVE => parsed.live.push(fact),
            Some(_) => bad(report, line_no, "cert too large: live facts"),
            None => bad(report, line_no, "bad live line"),
        },
        "join" => match parse_join(tokens) {
            Some(join) if parsed.joins.len() < CAP_JOINS => parsed.joins.push(join),
            Some(_) => bad(report, line_no, "cert too large: joins"),
            None => bad(report, line_no, "bad join line"),
        },
        "truncated" => {
            // The emitter hit its fact cap: the cert is incomplete.
            if tokens.len() == 2 && tokens[1] == "1" {
                bad(report, line_no, "cert truncated by emitter");
            } else {
                bad(report, line_no, "bad truncated line");
            }
        }
        "end" => match parse_end(tokens, line_start) {
            Some(end) => {
                parsed.end = Some(end);
                *seen_end = true;
            }
            None => bad(report, line_no, "bad end line"),
        },
        _ => bad(report, line_no, "unknown line in cert"),
    }
}

/// `loan <seq> holder <hash> target <hash> kind <0|1> field <n>`
fn parse_loan(tokens: &[&str]) -> Option<Loan> {
    if tokens.len() != 10
        || tokens[2] != "holder"
        || tokens[4] != "target"
        || tokens[6] != "kind"
        || tokens[8] != "field"
    {
        return None;
    }
    Some(Loan {
        seq: seq_range(tokens[1], CAP_LOANS)?,
        holder: parse_i64(tokens[3])?,
        target: parse_i64(tokens[5])?,
        kind: num_range(tokens[7], 0, 1)?,
        field: num_range(tokens[9], -1, FIELD_MAX)?,
    })
}

/// `contains <origin hash> <loan seq>`
fn parse_contains(tokens: &[&str]) -> Option<(i64, i64)> {
    if tokens.len() != 3 {
        return None;
    }
    Some((parse_i64(tokens[1])?, seq_range(tokens[2], CAP_LOANS)?))
}

/// `outlives <origin hash> <origin hash>`
fn parse_outlives(tokens: &[&str]) -> Option<(i64, i64)> {
    if tokens.len() != 3 {
        return None;
    }
    Some((parse_i64(tokens[1])?, parse_i64(tokens[2])?))
}

/// `invalidate <seq> target <hash> action <0|1|2> field <n>`
fn parse_invalidate(tokens: &[&str]) -> Option<Invalidation> {
    if tokens.len() != 8 || tokens[2] != "target" || tokens[4] != "action" || tokens[6] != "field" {
        return None;
    }
    Some(Invalidation {
        seq: seq_range(tokens[1], CAP_INVALIDATIONS)?,
        target: parse_i64(tokens[3])?,
        action: num_range(tokens[5], 0, 2)?,
        field: num_range(tokens[7], -1, FIELD_MAX)?,
    })
}

/// `live <loan seq> <invalidation seq> <0|1>`
fn parse_live(tokens: &[&str]) -> Option<(i64, i64, i64)> {
    if tokens.len() != 4 {
        return None;
    }
    Some((
        seq_range(tokens[1], CAP_LOANS)?,
        seq_range(tokens[2], CAP_INVALIDATIONS)?,
        num_range(tokens[3], 0, 1)?,
    ))
}

/// `end loans <n> invalidations <n> joins <n> digest <n>`
fn parse_end(tokens: &[&str], start: usize) -> Option<EndLine> {
    if tokens.len() != 9
        || tokens[1] != "loans"
        || tokens[3] != "invalidations"
        || tokens[5] != "joins"
        || tokens[7] != "digest"
    {
        return None;
    }
    Some(EndLine {
        loans: seq_range(tokens[2], CAP_LOANS)?,
        invalidations: seq_range(tokens[4], CAP_INVALIDATIONS)?,
        joins: seq_range(tokens[6], CAP_JOINS)?,
        digest: num_range(tokens[8], 0, DIGEST_MOD - 1)?,
        start,
    })
}

fn parse_join(tokens: &[&str]) -> Option<Join> {
    if tokens.len() != 17 || tokens[2] != "a" || tokens[7] != "b" || tokens[12] != "r" {
        return None;
    }
    let seq = seq_range(tokens[1], CAP_JOINS)?;
    let mut arms = [[0i64; 4]; 3];
    for (arm, slot) in arms.iter_mut().enumerate() {
        for (i, value) in slot.iter_mut().enumerate() {
            let tok = tokens[3 + arm * 5 + i];
            // moved flags are 0/1; shared/mut/mask are non-negative.
            *value = if i == 0 {
                num_range(tok, 0, 1)?
            } else {
                num_range(tok, 0, i64::MAX)?
            };
        }
    }
    Some(Join {
        seq,
        a: arms[0],
        b: arms[1],
        r: arms[2],
    })
}

/// Sequence numbers must be unique and contiguous, 0- or 1-based
/// (the checker tolerates both bases per category). Returns the base
/// and a seq-index -> row map.
fn seq_index(seqs: &[i64]) -> Option<(i64, Vec<usize>)> {
    if seqs.is_empty() {
        return Some((0, Vec::new()));
    }
    let base: i64 = if seqs.contains(&0) { 0 } else { 1 };
    let mut by_seq: Vec<Option<usize>> = vec![None; seqs.len()];
    for (row, &seq) in seqs.iter().enumerate() {
        let idx = usize::try_from(seq - base).ok()?;
        let slot = by_seq.get_mut(idx)?;
        if slot.is_some() {
            return None;
        }
        *slot = Some(row);
    }
    let by_seq: Option<Vec<usize>> = by_seq.into_iter().collect();
    by_seq.map(|rows| (base, rows))
}

fn fields_overlap(a: i64, b: i64) -> bool {
    a == -1 || b == -1 || a == b
}

/// Conflict matrix: write conflicts any live loan on the target;
/// borrow-shared conflicts a live mut loan; borrow-mut conflicts any
/// live loan — in each case only when the fields overlap.
fn conflicts(loan: &Loan, inv: &Invalidation) -> bool {
    loan.target == inv.target
        && fields_overlap(loan.field, inv.field)
        && (inv.action == 0 || inv.action == 2 || (inv.action == 1 && loan.kind == 1))
}

fn check_model(text: &str, parsed: &Parsed, end: EndLine, report: &mut CertReport) {
    if end.loans != i64::try_from(parsed.loans.len()).unwrap_or(-1) {
        report
            .problems
            .push("end line loan count mismatch".to_string());
    }
    if end.invalidations != i64::try_from(parsed.invalidations.len()).unwrap_or(-1) {
        report
            .problems
            .push("end line invalidation count mismatch".to_string());
    }
    if end.joins != i64::try_from(parsed.joins.len()).unwrap_or(-1) {
        report
            .problems
            .push("end line join count mismatch".to_string());
    }
    report.digest_ok = cert_digest(&text.as_bytes()[..end.start]) == end.digest;
    if !report.digest_ok {
        report.problems.push("digest mismatch".to_string());
    }

    let loan_seqs: Vec<i64> = parsed.loans.iter().map(|l| l.seq).collect();
    let inv_seqs: Vec<i64> = parsed.invalidations.iter().map(|i| i.seq).collect();
    let join_seqs: Vec<i64> = parsed.joins.iter().map(|j| j.seq).collect();
    let loan_index = seq_index(&loan_seqs);
    let inv_index = seq_index(&inv_seqs);
    if loan_index.is_none() {
        report
            .problems
            .push("loan seq not unique/contiguous".to_string());
    }
    if inv_index.is_none() {
        report
            .problems
            .push("invalidate seq not unique/contiguous".to_string());
    }
    if seq_index(&join_seqs).is_none() {
        report
            .problems
            .push("join seq not unique/contiguous".to_string());
    }
    let (Some((loan_base, loan_by_seq)), Some((inv_base, inv_by_seq))) = (loan_index, inv_index)
    else {
        return;
    };
    let nloan = parsed.loans.len();
    let ninv = parsed.invalidations.len();
    if nloan.saturating_mul(ninv) > CAP_LOAN_X_INVALIDATION {
        report
            .problems
            .push("cert too large: loan x invalidate".to_string());
        return;
    }

    // Origins: loan holders, contains origins, both outlives ends.
    // (Loan/invalidation targets enter only via an outlives fact.)
    let mut origins: BTreeMap<i64, usize> = BTreeMap::new();
    let add_origin = |hash: i64, origins: &mut BTreeMap<i64, usize>| {
        let next = origins.len();
        origins.entry(hash).or_insert(next);
    };
    for loan in &parsed.loans {
        add_origin(loan.holder, &mut origins);
    }
    for &(hash, _) in &parsed.contains {
        add_origin(hash, &mut origins);
    }
    for &(a, b) in &parsed.outlives {
        add_origin(a, &mut origins);
        add_origin(b, &mut origins);
    }
    if origins.len() > CAP_ORIGINS {
        report.problems.push("cert too large: origins".to_string());
        return;
    }
    let norg = origins.len();
    let origin_of = |hash: i64| origins.get(&hash).copied();

    // Base outlives relation plus reflexivity. The per-loan
    // outlives(holder, target) requirement is checked against this
    // base relation, before transitive closure — mirroring the
    // product checker (so holder == target needs no fact, but a
    // merely transitive path does not satisfy the requirement).
    let words = norg.div_ceil(64);
    let mut closure: Vec<Vec<u64>> = vec![vec![0; words]; norg];
    for (i, row) in closure.iter_mut().enumerate() {
        row[i / 64] |= 1u64 << (i % 64);
    }
    for &(a, b) in &parsed.outlives {
        if let (Some(oa), Some(ob)) = (origin_of(a), origin_of(b)) {
            closure[oa][ob / 64] |= 1u64 << (ob % 64);
        }
    }
    let reaches = |closure: &[Vec<u64>], from: usize, to: usize| -> bool {
        closure
            .get(from)
            .is_some_and(|row| row[to / 64] & (1u64 << (to % 64)) != 0)
    };

    // contains facts: resolve loan refs, remember per-loan origins.
    let mut contains_origins: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); nloan];
    let mut contains_pairs: BTreeSet<(i64, usize)> = BTreeSet::new();
    for &(hash, lseq) in &parsed.contains {
        let Some(lidx) = usize::try_from(lseq - loan_base)
            .ok()
            .filter(|i| *i < nloan)
        else {
            report
                .problems
                .push("contains references unknown loan".to_string());
            return;
        };
        if let Some(org) = origin_of(hash) {
            contains_origins[lidx].insert(org);
        }
        contains_pairs.insert((hash, lidx));
    }
    for (lidx, &row) in loan_by_seq.iter().enumerate() {
        let loan = &parsed.loans[row];
        if !contains_pairs.contains(&(loan.holder, lidx)) {
            report.problems.push(format!(
                "loan {} missing contains(holder, loan) fact",
                loan.seq
            ));
        }
        let outlives_ok = match (origin_of(loan.holder), origin_of(loan.target)) {
            (Some(oh), Some(ot)) => reaches(&closure, oh, ot),
            _ => false,
        };
        if !outlives_ok {
            report.problems.push(format!(
                "loan {} missing outlives(holder, target) fact",
                loan.seq
            ));
        }
    }
    if !report.problems.is_empty() {
        return;
    }

    // Outlives transitive closure (Warshall over bitset rows).
    for k in 0..norg {
        for r in 0..norg {
            if reaches(&closure, r, k) {
                let via_k = closure[k].clone();
                for (dst, src) in closure[r].iter_mut().zip(via_k.iter()) {
                    *dst |= *src;
                }
            }
        }
    }

    // Derived contains: A contains L and A outlives B => B contains L.
    let mut derived: Vec<Vec<bool>> = vec![vec![false; nloan]; norg];
    for &(hash, lseq) in &parsed.contains {
        let (Some(oa), Ok(lidx)) = (origin_of(hash), usize::try_from(lseq - loan_base)) else {
            continue;
        };
        for (b, row) in derived.iter_mut().enumerate() {
            if reaches(&closure, oa, b) {
                if let Some(cell) = row.get_mut(lidx) {
                    *cell = true;
                }
            }
        }
    }

    // Live grid: None = unasserted (the checker does not require a
    // live fact for every loan x invalidation pair; absence is only
    // contradicted via the closure rule below).
    let mut live_grid: Vec<Option<i64>> = vec![None; nloan * ninv];
    for &(lseq, iseq, value) in &parsed.live {
        let lidx = usize::try_from(lseq - loan_base)
            .ok()
            .filter(|i| *i < nloan);
        let iidx = usize::try_from(iseq - inv_base).ok().filter(|i| *i < ninv);
        let (Some(lidx), Some(iidx)) = (lidx, iidx) else {
            let what = if lidx.is_none() {
                "live references unknown loan"
            } else {
                "live references unknown invalidation"
            };
            report.problems.push(what.to_string());
            return;
        };
        let cell = &mut live_grid[lidx * ninv + iidx];
        if let Some(prev) = *cell {
            if prev != value {
                report.problems.push("contradictory live facts".to_string());
                return;
            }
        }
        *cell = Some(value);
    }
    let live_at = |lidx: usize, iidx: usize| live_grid[lidx * ninv + iidx];

    // Error rule: no loan asserted live conflicts with its
    // invalidation.
    for (lidx, &lrow) in loan_by_seq.iter().enumerate() {
        let loan = &parsed.loans[lrow];
        for (iidx, &irow) in inv_by_seq.iter().enumerate() {
            let inv = &parsed.invalidations[irow];
            if live_at(lidx, iidx) == Some(1) && conflicts(loan, inv) {
                report.problems.push(format!(
                    "error rule: loan {} live at conflicting invalidation {}",
                    loan.seq, inv.seq
                ));
            }
        }
    }

    // Closure vs live facts: an origin that is the only contains
    // origin of a loan live at an invalidation is itself live there;
    // every loan it derived-contains is then live there too, so a
    // live=0 fact — or a conflicting invalidation — for such a loan
    // contradicts the closure.
    for (iidx, &irow) in inv_by_seq.iter().enumerate() {
        let inv = &parsed.invalidations[irow];
        let mut live_origins: Vec<bool> = vec![false; norg];
        for (lidx, origins_of_loan) in contains_origins.iter().enumerate() {
            if live_at(lidx, iidx) == Some(1) && origins_of_loan.len() == 1 {
                if let Some(&org) = origins_of_loan.iter().next() {
                    live_origins[org] = true;
                }
            }
        }
        for (lidx, &lrow) in loan_by_seq.iter().enumerate() {
            let inferred = live_origins
                .iter()
                .enumerate()
                .any(|(org, &live)| live && derived[org][lidx]);
            if !inferred {
                continue;
            }
            let loan = &parsed.loans[lrow];
            if live_at(lidx, iidx) == Some(0) {
                report.problems.push(format!(
                    "live fact contradicts outlives/contains closure: \
                     loan {} asserted dead at invalidation {}",
                    loan.seq, inv.seq
                ));
            } else if live_at(lidx, iidx).is_none() && conflicts(loan, inv) {
                report.problems.push(format!(
                    "error rule: closure-live loan {} conflicts with invalidation {}",
                    loan.seq, inv.seq
                ));
            }
        }
    }

    // Join LUB: moved OR, shared max, mut max, mask OR. The product
    // checker's mask OR covers the low 62 bits; mirror that exactly.
    const MASK_BITS: i64 = (1i64 << 62) - 1;
    for join in &parsed.joins {
        let want_moved = i64::from(join.a[0] == 1 || join.b[0] == 1);
        if join.r[0] != want_moved {
            report
                .problems
                .push(format!("join {} result moved is not LUB", join.seq));
        }
        if join.r[1] != join.a[1].max(join.b[1]) {
            report
                .problems
                .push(format!("join {} result shared is not LUB", join.seq));
        }
        if join.r[2] != join.a[2].max(join.b[2]) {
            report
                .problems
                .push(format!("join {} result mut is not LUB", join.seq));
        }
        if join.r[3] != (join.a[3] | join.b[3]) & MASK_BITS {
            report
                .problems
                .push(format!("join {} result mask is not LUB", join.seq));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a cert in the observed format with a correct digest.
    /// `facts` is the fact-line block (each line newline-terminated,
    /// or empty); counts go on the end line as given, so tests can
    /// also build count-tampered certs whose digest still matches.
    fn cert(facts: &str, loans: i64, invalidations: i64, joins: i64) -> String {
        let head = format!("pirbaba-borrow-cert 1\ncompiler stage1\n{facts}");
        let digest = cert_digest(head.as_bytes());
        format!(
            "{head}end loans {loans} invalidations {invalidations} joins {joins} digest {digest}\n"
        )
    }

    /// One shared loan, dead at a write to its target, one join.
    const FACTS: &str = "\
loan 0 holder 100 target 200 kind 0 field -1
contains 100 0
outlives 100 200
invalidate 0 target 200 action 0 field -1
live 0 0 0
join 0 a 0 1 0 5 b 1 0 1 2 r 1 1 1 7
";

    fn assert_valid(text: &str) {
        let report = verify_cert(text);
        assert!(
            report.is_valid(),
            "expected valid, got {:?}",
            report.problems
        );
        assert!(report.digest_ok);
    }

    fn assert_invalid(text: &str, needle: &str) {
        let report = verify_cert(text);
        assert!(
            report.problems.iter().any(|p| p.contains(needle)),
            "expected problem containing {needle:?}, got {:?}",
            report.problems
        );
    }

    #[test]
    fn empty_facts_cert_is_valid() {
        assert_valid(&cert("", 0, 0, 0));
        let report = verify_cert(&cert("", 0, 0, 0));
        assert_eq!(report.lines, 3);
        assert_eq!(report.compiler.as_deref(), Some("stage1"));
    }

    #[test]
    fn fact_bearing_cert_is_valid() {
        assert_valid(&cert(FACTS, 1, 1, 1));
    }

    #[test]
    fn one_based_sequences_are_valid() {
        let facts = "\
loan 1 holder 100 target 200 kind 1 field -1
contains 100 1
outlives 100 200
invalidate 1 target 200 action 1 field -1
live 1 1 0
join 1 a 0 0 1 0 b 0 0 1 0 r 0 0 1 0
";
        assert_valid(&cert(facts, 1, 1, 1));
    }

    #[test]
    fn disjoint_fields_do_not_conflict() {
        // Mut loan on field 0 stays live across a shared borrow of
        // field 1; a shared loan stays live across a shared borrow
        // of the whole place.
        let facts = "\
loan 0 holder 100 target 200 kind 1 field 0
loan 1 holder 101 target 300 kind 0 field -1
contains 100 0
contains 101 1
outlives 100 200
outlives 101 300
invalidate 0 target 200 action 1 field 1
invalidate 1 target 300 action 1 field -1
live 0 0 1
live 1 1 1
";
        assert_valid(&cert(facts, 2, 2, 0));
    }

    #[test]
    fn absent_live_fact_is_unasserted_not_dead() {
        // No live line at all: the checker accepts (absence is only
        // contradicted through the closure rule).
        let facts = "\
loan 0 holder 100 target 200 kind 0 field -1
contains 100 0
outlives 100 200
invalidate 0 target 999 action 0 field -1
";
        assert_valid(&cert(facts, 1, 1, 0));
    }

    #[test]
    fn tamper_count_changed() {
        // End line is outside the digest, so this isolates the
        // count check.
        assert_invalid(&cert(FACTS, 2, 1, 1), "loan count mismatch");
        assert_invalid(&cert(FACTS, 1, 0, 1), "invalidation count mismatch");
        assert_invalid(&cert(FACTS, 1, 1, 0), "join count mismatch");
    }

    #[test]
    fn tamper_fact_removed_digest_stale() {
        let valid = cert(FACTS, 1, 1, 1);
        let removed = valid.replace("contains 100 0\n", "");
        assert_invalid(&removed, "digest mismatch");
    }

    #[test]
    fn tamper_fact_removed_digest_recomputed() {
        // Even with a forged-correct digest, the model catches it.
        let facts = FACTS.replace("contains 100 0\n", "");
        assert_invalid(&cert(&facts, 1, 1, 1), "missing contains(holder, loan)");
        let facts = FACTS.replace("outlives 100 200\n", "");
        assert_invalid(&cert(&facts, 1, 1, 1), "missing outlives(holder, target)");
    }

    #[test]
    fn tamper_fact_added() {
        // Extra loan without updating the end-line count.
        let facts = format!("{FACTS}loan 1 holder 100 target 200 kind 0 field -1\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "loan count mismatch");
        // Unknown fact kind, digest recomputed.
        let facts = format!("{FACTS}frobnicate 1 2 3\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "unknown line in cert");
        // Extra live fact asserting the loan live at the write.
        let facts = FACTS.replace("live 0 0 0\n", "live 0 0 1\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "error rule");
    }

    #[test]
    fn tamper_digest_flipped() {
        let valid = cert(FACTS, 1, 1, 1);
        let head = format!("pirbaba-borrow-cert 1\ncompiler stage1\n{FACTS}");
        let wrong = (cert_digest(head.as_bytes()) + 1) % DIGEST_MOD;
        let flipped = valid.replace(
            &format!("digest {}", cert_digest(head.as_bytes())),
            &format!("digest {wrong}"),
        );
        assert_invalid(&flipped, "digest mismatch");
    }

    #[test]
    fn tamper_header_and_compiler() {
        let valid = cert(FACTS, 1, 1, 1);
        assert_invalid(
            &valid.replace("pirbaba-borrow-cert 1", "pirbaba-borrow-cert 2"),
            "unsupported cert version",
        );
        assert_invalid(
            &valid.replace("pirbaba-borrow-cert 1", "borrow-cert 1"),
            "bad header line",
        );
        assert_invalid(
            &valid.replace("compiler stage1", "compiler stage2"),
            "unknown compiler in cert",
        );
        // Header dropped entirely: compiler line lands in header slot.
        let dropped = valid.replacen("pirbaba-borrow-cert 1\n", "", 1);
        assert_invalid(&dropped, "bad header line");
    }

    #[test]
    fn tamper_truncation_and_trailing_content() {
        assert_invalid("", "empty file");
        assert_invalid(
            "pirbaba-borrow-cert 1\ncompiler stage1\n",
            "missing end line",
        );
        let valid = cert(FACTS, 1, 1, 1);
        assert_invalid(
            &format!("{valid}loan 9 holder 1 target 2 kind 0 field -1\n"),
            "content after end line",
        );
        let facts = format!("{FACTS}truncated 1\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "cert truncated by emitter");
        let facts = format!("{FACTS}\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "empty line");
    }

    #[test]
    fn tamper_sequence_gap_and_duplicate() {
        let gap = "\
loan 0 holder 100 target 200 kind 0 field -1
loan 2 holder 100 target 200 kind 0 field -1
contains 100 0
contains 100 2
outlives 100 200
";
        assert_invalid(&cert(gap, 2, 0, 0), "loan seq not unique/contiguous");
        let dup = gap
            .replace("loan 2", "loan 0")
            .replace("contains 100 2", "contains 100 0");
        assert_invalid(&cert(&dup, 2, 0, 0), "loan seq not unique/contiguous");
    }

    #[test]
    fn tamper_live_contradictions_and_unknown_refs() {
        let facts = format!("{FACTS}live 0 0 1\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "contradictory live facts");
        let facts = format!("{FACTS}live 7 0 0\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "live references unknown loan");
        let facts = format!("{FACTS}live 0 7 0\n");
        assert_invalid(
            &cert(&facts, 1, 1, 1),
            "live references unknown invalidation",
        );
        let facts = format!("{FACTS}contains 100 7\n");
        assert_invalid(&cert(&facts, 1, 1, 1), "contains references unknown loan");
    }

    #[test]
    fn tamper_error_rule_matrix() {
        // Mut loan live across a shared borrow of the same place.
        let facts = "\
loan 0 holder 100 target 200 kind 1 field -1
contains 100 0
outlives 100 200
invalidate 0 target 200 action 1 field -1
live 0 0 1
";
        assert_invalid(&cert(facts, 1, 1, 0), "error rule");
        // Shared loan live across a mut borrow, same field.
        let facts = facts
            .replace("kind 1", "kind 0")
            .replace("action 1", "action 2");
        assert_invalid(&cert(&facts, 1, 1, 0), "error rule");
    }

    #[test]
    fn tamper_closure_contradiction() {
        // Origin 300 is the sole contains origin of loan 1, live at
        // invalidation 0, so 300 is live there; 100 contains loan 0
        // and outlives 300, so 300 derived-contains loan 0, which
        // must then be live there too — but it is asserted dead.
        let facts = "\
loan 0 holder 100 target 200 kind 0 field -1
loan 1 holder 300 target 400 kind 0 field -1
contains 100 0
contains 300 1
outlives 100 200
outlives 100 300
outlives 300 400
invalidate 0 target 999 action 0 field -1
live 1 0 1
live 0 0 0
";
        assert_invalid(
            &cert(facts, 2, 1, 0),
            "live fact contradicts outlives/contains closure",
        );
        // Same shape, loan 0 unasserted but the invalidation writes
        // its target: closure-live conflict.
        let facts = facts
            .replace("target 999", "target 200")
            .replace("live 0 0 0\n", "");
        assert_invalid(&cert(&facts, 2, 1, 0), "closure-live loan 0 conflicts");
    }

    #[test]
    fn tamper_join_not_lub() {
        for (from, to, needle) in [
            ("r 1 1 1 7", "r 0 1 1 7", "moved is not LUB"),
            ("r 1 1 1 7", "r 1 0 1 7", "shared is not LUB"),
            ("r 1 1 1 7", "r 1 1 0 7", "mut is not LUB"),
            ("r 1 1 1 7", "r 1 1 1 5", "mask is not LUB"),
        ] {
            let facts = FACTS.replace(from, to);
            assert_invalid(&cert(&facts, 1, 1, 1), needle);
        }
    }

    #[test]
    fn tamper_malformed_numbers_and_keywords() {
        for (from, to) in [
            ("kind 0", "kind 2"),
            ("action 0", "action 3"),
            ("field -1\ncontains", "field -2\ncontains"),
            ("holder 100", "holder +100"),
            ("holder 100", "holder 99999999999999999999999"),
            ("holder 100", "holds 100"),
            ("live 0 0 0", "live 0 0 2"),
        ] {
            let facts = FACTS.replace(from, to);
            let report = verify_cert(&cert(&facts, 1, 1, 1));
            assert!(
                !report.is_valid(),
                "mutation {from:?} -> {to:?} unexpectedly valid"
            );
        }
    }

    #[test]
    fn tamper_oversized_cert() {
        let mut facts = String::new();
        for seq in 0..=CAP_LOANS {
            facts.push_str(&format!(
                "loan {seq} holder 100 target 200 kind 0 field -1\n"
            ));
        }
        let report = verify_cert(&cert(&facts, 0, 0, 0));
        assert!(
            report
                .problems
                .iter()
                .any(|p| p.contains("cert too large: loans")),
            "got {:?}",
            report.problems
        );
        let huge = "x".repeat(FILE_CAP + 1);
        assert_invalid(&huge, "cert too large: file");
    }

    #[test]
    fn garbage_never_panics_and_never_valid() {
        for text in [
            "\n\n\n",
            "pirbaba-borrow-cert",
            "pirbaba-borrow-cert 1\ncompiler stage1\nend loans -1 invalidations 0 joins 0 digest 0\n",
            "pirbaba-borrow-cert 1\ncompiler stage1\nloan 0 holder 1 target 2 kind 0 field -1 extra\nend loans 1 invalidations 0 joins 0 digest 0\n",
            "\u{1f980} \u{1f980}\n",
        ] {
            assert!(!verify_cert(text).is_valid(), "input {text:?} valid");
        }
    }
}
