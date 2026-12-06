//! Source-preserving S-expressions. Nodes are stored in preorder so parsing,
//! skipping a subtree, and dropping the document do not recurse.

mod decimal;
mod parser;

use std::borrow::Cow;
use thiserror::Error;

pub use decimal::parse_mm_to_nm;
pub use parser::parse;

/// One-based source line and Unicode column, with a zero-based byte offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Span {
    pub line: usize,
    pub col: usize,
    pub offset: usize,
}

impl Span {
    pub const fn new(line: usize, col: usize, offset: usize) -> Self {
        Self { line, col, offset }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("syntax error at line {}, column {}: {message}", span.line, span.col)]
    Syntax { span: Span, message: String },
    #[error("invalid decimal millimeter value")]
    InvalidDecimal,
    #[error("length is not an exact number of nanometers")]
    SubNanometer,
    #[error("length exceeds the signed 64-bit nanometer range")]
    Overflow,
}

impl ParseError {
    pub fn at(span: Span, message: impl Into<String>) -> Self {
        Self::Syntax {
            span,
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SExpr<'a> {
    Atom(Cow<'a, str>),
    String(Cow<'a, str>),
    List,
}

#[derive(Debug)]
struct Entry<'a> {
    kind: SExpr<'a>,
    span: Span,
    byte_end: usize,
    /// Index of the first node following this entire expression.
    next: usize,
}

#[derive(Debug)]
pub struct Document<'a> {
    source: &'a str,
    entries: Vec<Entry<'a>>,
}

impl<'a> Document<'a> {
    pub fn roots(&self) -> Nodes<'_, 'a> {
        Nodes {
            document: self,
            index: 0,
            end: self.entries.len(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Node<'d, 'a> {
    document: &'d Document<'a>,
    index: usize,
}

impl<'d, 'a> Node<'d, 'a> {
    pub fn kind(self) -> &'d SExpr<'a> {
        &self.document.entries[self.index].kind
    }

    pub fn text(self) -> Option<&'d str> {
        match self.kind() {
            SExpr::Atom(value) | SExpr::String(value) => Some(value),
            SExpr::List => None,
        }
    }

    pub fn span(self) -> Span {
        self.document.entries[self.index].span
    }

    /// Original spelling including delimiters, escapes and interior whitespace.
    pub fn raw(self) -> &'a str {
        let entry = &self.document.entries[self.index];
        &self.document.source[entry.span.offset..entry.byte_end]
    }

    pub fn children(self) -> Nodes<'d, 'a> {
        Nodes {
            document: self.document,
            index: self.index + 1,
            end: self.document.entries[self.index].next,
        }
    }

    /// Match a list headed by an unquoted symbol.
    pub fn is_list(self, head: &str) -> bool {
        matches!(self.children().next().map(Node::kind), Some(SExpr::Atom(name)) if name == head)
    }
}

#[derive(Clone)]
pub struct Nodes<'d, 'a> {
    document: &'d Document<'a>,
    index: usize,
    end: usize,
}

impl<'d, 'a> Iterator for Nodes<'d, 'a> {
    type Item = Node<'d, 'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index >= self.end {
            return None;
        }
        let node = Node {
            document: self.document,
            index: self.index,
        };
        self.index = self.document.entries[self.index].next;
        Some(node)
    }
}
