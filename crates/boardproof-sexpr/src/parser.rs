use std::borrow::Cow;

use crate::{Document, Entry, ParseError, SExpr, Span};

struct Cursor<'a> {
    source: &'a str,
    pos: Span,
    line_has_token: bool,
}

impl<'a> Cursor<'a> {
    fn peek(&self) -> Option<char> {
        self.source[self.pos.offset..].chars().next()
    }

    fn advance(&mut self, ch: char) {
        let offset = self.pos.offset;
        self.pos.offset += ch.len_utf8();
        match ch {
            '\r' | '\n' => {
                if ch != '\n' || !self.source[..offset].ends_with('\r') {
                    self.pos.line += 1;
                }
                self.pos.col = 1;
                self.line_has_token = false;
            }
            _ => {
                self.pos.col += 1;
                self.line_has_token |= !ch.is_ascii_whitespace();
            }
        }
    }

    // Decode escapes into bytes so consecutive numeric escapes can encode a
    // single UTF-8 character. Keep unknown backslash sequences verbatim.
    fn escape(&mut self, out: &mut Vec<u8>, start: Span) -> Result<(), ParseError> {
        self.advance('\\');
        let ch = self
            .peek()
            .ok_or_else(|| ParseError::at(start, "unterminated escape"))?;
        if ch == 'x' || matches!(ch, '0'..='7') {
            let (radix, limit) = if ch == 'x' {
                self.advance(ch);
                if !self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
                    out.extend_from_slice(b"\\x");
                    return Ok(());
                }
                (16, 2)
            } else {
                (8, 3)
            };
            let mut value = 0;
            for _ in 0..limit {
                let Some((c, digit)) = self.peek().and_then(|c| c.to_digit(radix).map(|d| (c, d)))
                else {
                    break;
                };
                self.advance(c);
                value = value * radix + digit;
            }
            out.push(
                u8::try_from(value)
                    .map_err(|_| ParseError::at(start, "numeric string escape exceeds one byte"))?,
            );
            return Ok(());
        }
        let byte = match ch {
            '"' => b'"',
            '\\' => b'\\',
            'a' => 7,
            'b' => 8,
            'f' => 12,
            'n' => b'\n',
            'r' => b'\r',
            't' => b'\t',
            'v' => 11,
            _ => {
                out.push(b'\\');
                return Ok(());
            }
        };
        self.advance(ch);
        out.push(byte);
        Ok(())
    }

    fn string(&mut self) -> Result<Cow<'a, str>, ParseError> {
        let opening = self.pos;
        self.advance('"');
        let mut chunk = self.pos.offset;
        let mut decoded = None::<Vec<u8>>;
        while let Some(ch) = self.peek() {
            match ch {
                '"' => {
                    let tail = &self.source[chunk..self.pos.offset];
                    self.advance(ch);
                    return match decoded {
                        None => Ok(Cow::Borrowed(tail)),
                        Some(mut bytes) => {
                            bytes.extend_from_slice(tail.as_bytes());
                            String::from_utf8(bytes)
                                .map(Cow::Owned)
                                .map_err(|_| ParseError::at(opening, "escaped string is not UTF-8"))
                        }
                    };
                }
                '\\' => {
                    let bytes = decoded.get_or_insert_with(Vec::new);
                    bytes.extend_from_slice(&self.source.as_bytes()[chunk..self.pos.offset]);
                    self.escape(bytes, self.pos)?;
                    chunk = self.pos.offset;
                }
                _ => self.advance(ch),
            }
        }
        Err(ParseError::at(opening, "unterminated quoted string"))
    }
}

/// Parse all expressions, retaining their original source ranges.
pub fn parse(source: &str) -> Result<Document<'_>, ParseError> {
    let mut cursor = Cursor {
        source,
        pos: Span::new(1, 1, if source.starts_with('\u{feff}') { 3 } else { 0 }),
        line_has_token: false,
    };
    let mut entries = Vec::<Entry<'_>>::new();
    let mut open_lists = Vec::<usize>::new();
    while let Some(ch) = cursor.peek() {
        let span = cursor.pos;
        let kind = match ch {
            ch if ch.is_ascii_whitespace() => {
                cursor.advance(ch);
                continue;
            }
            '#' if !cursor.line_has_token => {
                while let Some(c) = cursor.peek().filter(|c| !matches!(c, '\r' | '\n')) {
                    cursor.advance(c);
                }
                continue;
            }
            '(' => {
                open_lists.push(entries.len());
                cursor.advance(ch);
                SExpr::List
            }
            ')' => {
                let index = open_lists
                    .pop()
                    .ok_or_else(|| ParseError::at(span, "unexpected ')'"))?;
                cursor.advance(ch);
                entries[index].byte_end = cursor.pos.offset;
                entries[index].next = entries.len();
                continue;
            }
            '"' => SExpr::String(cursor.string()?),
            _ => {
                while let Some(c) = cursor
                    .peek()
                    .filter(|c| !c.is_ascii_whitespace() && !matches!(c, '(' | ')' | '"'))
                {
                    cursor.advance(c);
                }
                SExpr::Atom(Cow::Borrowed(&source[span.offset..cursor.pos.offset]))
            }
        };
        entries.push(Entry {
            kind,
            span,
            byte_end: cursor.pos.offset,
            next: entries.len() + 1,
        });
    }
    if let Some(index) = open_lists.pop() {
        return Err(ParseError::at(entries[index].span, "unclosed '('"));
    }
    Ok(Document { source, entries })
}
