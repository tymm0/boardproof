//! Span-preserving, lossless S-expression parser for KiCad files.
//!
//! This crate intentionally contains zero EDA domain logic.

use std::borrow::Cow;
use thiserror::Error;

/// Source location within an S-expression input buffer (1-based line and column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// 0-based byte offset from start of input.
    pub offset: usize,
}

impl Span {
    /// Create a new [`Span`].
    #[must_use]
    pub const fn new(line: u32, col: u32, offset: usize) -> Self {
        Self { line, col, offset }
    }
}

/// Errors returned while tokenizing or parsing S-expression inputs.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    /// Placeholder error prior to Phase 2 parser implementation.
    #[error("S-expression parser is not yet implemented")]
    NotImplemented,
    /// Unexpected token or syntax error at a source span.
    #[error("syntax error at line {}, column {}: {message}", span.line, span.col)]
    Syntax {
        /// Location where the syntax error occurred.
        span: Span,
        /// Human-readable error message.
        message: String,
    },
}

/// A parsed S-expression node preserving its starting source [`Span`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SExpr<'a> {
    /// An unquoted symbol/number or unescaped quoted string atom.
    Atom {
        /// Atom text (zero-copy when unescaped).
        value: Cow<'a, str>,
        /// Starting source span.
        span: Span,
    },
    /// A parenthesized list of child S-expressions.
    List {
        /// Child nodes in source order.
        items: Vec<SExpr<'a>>,
        /// Starting source span of the opening `(`.
        span: Span,
    },
}

/// Parse an S-expression document into a list of top-level [`SExpr`] nodes.
///
/// Full iterative explicit-stack parsing and exact decimal nanometer parsing
/// are implemented in Phase 2.
pub fn parse(_input: &str) -> Result<Vec<SExpr<'_>>, ParseError> {
    Err(ParseError::NotImplemented)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn span_ordering_is_deterministic() {
        let a = Span::new(1, 1, 0);
        let b = Span::new(2, 4, 15);
        assert!(a < b);
    }
}
