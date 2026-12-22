//! pirbaba-ref: Rust reference compiler (oracle/verifier) for Pirbaba.
//!
//! The assembly self-hosted Pirbaba compiler is the product. This
//! reference exists to define expected behaviour independently, find
//! segfault-class compiler bugs by differential testing, and verify
//! the borrow certificate. It is not a rewrite or replacement.

pub mod ast;
pub mod cert;
pub mod check;
pub mod interp;
pub mod lexer;
pub mod parser;

/// Full reference pipeline: parse + check. Returns diagnostics
/// (empty = accept).
pub fn check_source(src: &str) -> Result<ast::Program, Vec<lexer::Diag>> {
    match parser::parse_source(src) {
        Ok(prog) => {
            let errors = check::check(&prog);
            if errors.is_empty() {
                Ok(prog)
            } else {
                Err(errors)
            }
        }
        Err(d) => Err(vec![d]),
    }
}
