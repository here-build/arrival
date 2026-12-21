//! Pure Scheme <-> Sugarcoat syntax lens.
//!
//! Re-exports the runtime-free reader, renderer, canonical Scheme printer, and
//! UTF-16 span alignment built on top of [`arrival_syntax`].

mod align;
mod read;
mod render;

use arrival_syntax::ArrivalSyntaxError;
use serde::{Deserialize, Serialize};
use std::fmt;

pub use align::{AlignResult, SugarcoatSpan, SugarcoatSpanPair, align_sugarcoat_scheme};
pub use read::{
    R7RS_ACCESSOR_DEPTH, ReadOpts, read_sugarcoat, read_sugarcoat_expr,
    read_sugarcoat_with_opts, sugarcoat_to_scheme, sugarcoat_to_scheme_with_opts, top_form_spans,
};
pub use render::{
    PairStep, Skin, SugarcoatOpts, accessor_step_letters, collect_kwarg_heads,
    collect_nil_allowed, decode_accessor, encode_accessor, inline_scheme, inline_sugarcoat,
    node_eq, normalize_polyglot, print_scheme, print_scheme_forms, render_forms_as_sugarcoat,
    scheme_to_sugarcoat, scheme_to_sugarcoat_with_opts, surface_needs_sugar_reader,
};

/// Errors produced by the Sugarcoat reader, renderer, or span alignment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SugarcoatError {
    /// Malformed Sugarcoat syntax (unbalanced delimiter, invalid subscript, broken curly, ...).
    Syntax(String),
    /// Malformed Scheme source returned by `arrival_syntax`.
    SchemeParse(ArrivalSyntaxError),
    /// Form count mismatch between Sugarcoat input and its canonical Scheme reprint.
    AlignMismatch { sugarcoat: usize, scheme: usize },
}

impl fmt::Display for SugarcoatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Syntax(msg) => f.write_str(msg),
            Self::SchemeParse(err) => write!(f, "{err}"),
            Self::AlignMismatch { sugarcoat, scheme } => write!(
                f,
                "alignment form count mismatch: sugarcoat has {sugarcoat}, scheme reprint has {scheme}"
            ),
        }
    }
}

impl std::error::Error for SugarcoatError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::SchemeParse(err) => Some(err),
            Self::Syntax(_) | Self::AlignMismatch { .. } => None,
        }
    }
}

impl From<ArrivalSyntaxError> for SugarcoatError {
    fn from(err: ArrivalSyntaxError) -> Self {
        Self::SchemeParse(err)
    }
}
