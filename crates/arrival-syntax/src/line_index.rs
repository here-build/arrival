use crate::errors::Span;
use serde::{Deserialize, Serialize};

/// 0-based line / 0-based UTF-16 column coordinate in source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineCol {
    pub line: u32,
    pub col: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpanLineCols {
    pub start: LineCol,
    pub end: LineCol,
}

/// Immutable line-start offset table built in one pass over the original source
/// string without stripping `\r` (preserving exact UTF-16 offsets across LF, CRLF,
/// and standalone CR).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineIndex {
    pub length: u32,
    pub starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(src: &str) -> Self {
        let mut starts = vec![0u32];
        let mut u16_pos = 0u32;
        let mut chars = src.chars().peekable();
        while let Some(ch) = chars.next() {
            u16_pos += ch.len_utf16() as u32;
            if ch == '\r' {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    u16_pos += 1;
                }
                starts.push(u16_pos);
            } else if ch == '\n' {
                starts.push(u16_pos);
            }
        }
        Self {
            length: u16_pos,
            starts,
        }
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    /// Map a UTF-16 offset into `{ line, col }` (0-based line, 0-based col).
    pub fn offset_to_line_col(&self, offset: i64) -> LineCol {
        let clamped = if offset <= 0 {
            0u32
        } else {
            u32::try_from(offset).unwrap_or(self.length).min(self.length)
        };
        let mut lo = 0usize;
        let mut hi = self.starts.len().saturating_sub(1);
        while lo < hi {
            let mid = (lo + hi + 1) >> 1;
            if self.starts[mid] <= clamped {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        LineCol {
            line: lo as u32,
            col: clamped - self.starts[lo],
        }
    }

    /// Map a UTF-16 offset into Arrival reader coordinates (1-based line, 0-based col).
    pub fn offset_to_line1_col0(&self, offset: i64) -> LineCol {
        let lc = self.offset_to_line_col(offset);
        LineCol {
            line: lc.line + 1,
            col: lc.col,
        }
    }

    /// Convert a half-open UTF-16 span `[start, end)` into start/end line/col coordinates.
    pub fn span_to_line_cols(&self, span: Span) -> SpanLineCols {
        SpanLineCols {
            start: self.offset_to_line_col(i64::from(span[0])),
            end: self.offset_to_line_col(i64::from(span[1])),
        }
    }
}
