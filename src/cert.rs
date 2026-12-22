//! Borrow-certificate verifier (Phase 1 sketch).
//!
//! Pirbaba's `--borrow-cert` writes `<output>.borrow-cert`: loan facts
//! (holder/target name hashes, kind, field), contains/outlives facts,
//! invalidation facts with the compiler's live decision per loan, CFG
//! join facts, counts and a polynomial digest (LANGUAGE.md §4,
//! SOUNDNESS.md §8). The existing checker is a Pirbaba program
//! (`tools/borrow_cert_check.prr`, exit 42 = valid).
//!
//! Phase 1 state, honestly: the exact line format and digest
//! polynomial are not documented in LANGUAGE.md/SOUNDNESS.md, so this
//! verifier checks the structural invariants that are documented
//! (non-empty fact lines, an end/counts/digest line, no unknown
//! truncation) and reports the observed line categories. Full model
//! re-checking (error rule, conflict matrix, join LUB, outlives
//! closure) needs the format spec from the creator side — recorded
//! as a Phase 2 gate in README.md, not faked here.

use std::collections::BTreeMap;

pub struct CertReport {
    pub lines: usize,
    pub categories: BTreeMap<String, usize>,
    pub has_digest_line: bool,
    pub problems: Vec<String>,
}

pub fn verify_cert(text: &str) -> CertReport {
    let mut categories: BTreeMap<String, usize> = BTreeMap::new();
    let mut problems = Vec::new();
    let mut has_digest_line = false;
    let mut lines = 0usize;
    for (idx, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        lines += 1;
        let first = line.split_whitespace().next().unwrap_or("");
        *categories.entry(first.to_string()).or_insert(0) += 1;
        if line.contains("digest") {
            has_digest_line = true;
        }
        if line.len() > 8192 {
            problems.push(format!("line {} suspiciously long", idx + 1));
        }
    }
    if lines == 0 {
        problems.push("certificate is empty".to_string());
    }
    // Observed 0.12.0 format (CI-generated sidecar):
    //   pirbaba-borrow-cert 1
    //   compiler stage1
    //   end loans <n> invalidations <n> joins <n> digest <n>
    let mut saw_header = false;
    let mut saw_end = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("pirbaba-borrow-cert") {
            saw_header = true;
        }
        if line.starts_with("end ") {
            saw_end = true;
            let parts: Vec<&str> = line.split_whitespace().collect();
            // end loans N invalidations N joins N digest N
            if parts.len() != 9
                || parts[1] != "loans"
                || parts[3] != "invalidations"
                || parts[5] != "joins"
                || parts[7] != "digest"
                || [parts[2], parts[4], parts[6], parts[8]]
                    .iter()
                    .any(|n| n.parse::<i64>().is_err())
            {
                problems.push(format!("malformed end line: {line}"));
            }
        }
    }
    if lines > 0 && !saw_header {
        problems.push("missing pirbaba-borrow-cert header".to_string());
    }
    if lines > 0 && !saw_end {
        problems.push("missing end counts/digest line".to_string());
    }
    if !has_digest_line {
        problems.push("no digest/end line found".to_string());
    }
    CertReport {
        lines,
        categories,
        has_digest_line,
        problems,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structural_check() {
        let report = verify_cert("pirbaba-borrow-cert 1\ncompiler stage1\nend loans 0 invalidations 0 joins 0 digest 606832945\n");
        assert_eq!(report.lines, 3);
        assert!(report.has_digest_line);
        assert!(report.problems.is_empty());
        assert!(!verify_cert("").problems.is_empty());
    }
}
