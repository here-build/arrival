use serde::{Deserialize, Serialize};
use std::fmt;

/// Half-open UTF-16 code-unit range `[start, end)` in original source text.
pub type Span = [u32; 2];

/// Structured lexical or syntactic diagnostic emitted without throwing in tolerant mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyntaxDiagnostic {
    pub code: String,
    pub message: String,
    pub span: Span,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unterminated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

/// Syntax error returned by strict `parse_sexprs` / `parse_syntax` when `tolerant` is false.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArrivalSyntaxError {
    pub code: String,
    pub message: String,
    pub span: Span,
    pub unterminated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl ArrivalSyntaxError {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        span: Span,
        unterminated: bool,
        hint: Option<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            span,
            unterminated,
            hint,
        }
    }
}

impl fmt::Display for ArrivalSyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ArrivalSyntaxError {}
