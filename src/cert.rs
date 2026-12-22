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
        let report = verify_cert("loan 0 1 2\nend counts 1 digest 123\n");
        assert_eq!(report.lines, 2);
        assert!(report.has_digest_line);
        assert!(report.problems.is_empty());
        assert!(!verify_cert("").problems.is_empty());
    }
}
