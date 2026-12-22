//! Pirbaba compiler, Rust implementation.
//!
//! Owner ruling 2026-12-22: the Rust compiler is the product and
//! the assembly compiler is retired as the direction of travel.
//! Until the parity gates in `docs/MIGRATION.md` pass, the released
//! assembly compiler remains the differential oracle/baseline and
//! the installable compiler; this crate must not claim parity it
//! has not measured. The differential method (corpus + fuzz vs the
//! released compiler, borrow-certificate verification) is retained
//! as the migration proof mechanism.

pub mod ast;
pub mod cert;
pub mod check;
pub mod codegen_c;
pub mod fuzzgen;
pub mod interp;
pub mod ir;
pub mod lexer;
pub mod modules;
pub mod parser;
pub mod stdmodel;

fn check_program(prog: ast::Program) -> Result<ast::Program, Vec<lexer::Diag>> {
    let errors = check::check(&prog);
    if errors.is_empty() {
        Ok(prog)
    } else {
        Err(errors)
    }
}

/// Full reference pipeline for source text: splice (std stub only;
/// non-std imports need a file context) + check. Returns
/// diagnostics (empty = accept) via the Err arm.
pub fn check_source(src: &str) -> Result<ast::Program, Vec<lexer::Diag>> {
    match modules::load_source(src, None) {
        Ok(prog) => check_program(prog),
        Err(diags) => Err(diags),
    }
}

/// Full reference pipeline for a file: module splicing relative to
/// the entry file + check.
pub fn check_file(path: &std::path::Path) -> Result<ast::Program, Vec<lexer::Diag>> {
    match modules::load_file(path) {
        Ok(prog) => check_program(prog),
        Err(diags) => Err(diags),
    }
}
