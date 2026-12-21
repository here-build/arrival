use crate::SugarcoatError;
use crate::read::read_sugarcoat;
use crate::render::print_scheme_forms;
use arrival_syntax::{Node, parse_sexprs};
use serde::{Deserialize, Serialize};

/// One paired node: the same datum's UTF-16 span in both projections.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SugarcoatSpanPair {
    #[serde(rename = "sugarcoatStart")]
    pub sugarcoat_start: u32,
    #[serde(rename = "sugarcoatEnd")]
    pub sugarcoat_end: u32,
    #[serde(rename = "schemeStart")]
    pub scheme_start: u32,
    #[serde(rename = "schemeEnd")]
    pub scheme_end: u32,
    pub exact: bool,
}

/// UTF-16 start + length span in Sugarcoat coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SugarcoatSpan {
    pub start: u32,
    pub length: u32,
}

/// Bidirectional UTF-16 coordinate mapping between a Sugarcoat buffer and its
/// canonical Scheme reprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlignResult {
    pub scheme: String,
    pub pairs: Vec<SugarcoatSpanPair>,
}

impl AlignResult {
    /// Translate a Sugarcoat UTF-16 position to a Scheme UTF-16 position through
    /// exact atom pairs only (inclusive of an atom's end offset).
    pub fn to_scheme(&self, sugarcoat_pos: u32) -> Option<u32> {
        let p = innermost(
            &self.pairs,
            |q| q.exact && q.sugarcoat_start <= sugarcoat_pos && sugarcoat_pos <= q.sugarcoat_end,
            |q| q.sugarcoat_end.saturating_sub(q.sugarcoat_start),
        )?;
        let delta = sugarcoat_pos.saturating_sub(p.sugarcoat_start);
        let max_delta = p.scheme_end.saturating_sub(p.scheme_start);
        Some(p.scheme_start.saturating_add(delta.min(max_delta)))
    }

    /// Translate a Scheme UTF-16 span to a Sugarcoat UTF-16 span. Exact within an
    /// exact atom pair; otherwise lifts to the innermost containing pair.
    pub fn to_sugarcoat(&self, scheme_start: u32, scheme_length: u32) -> Option<SugarcoatSpan> {
        let end = scheme_start.saturating_add(scheme_length);
        let p = innermost(
            &self.pairs,
            |q| q.scheme_start <= scheme_start && end <= q.scheme_end,
            |q| q.scheme_end.saturating_sub(q.scheme_start),
        )?;
        if p.exact {
            Some(SugarcoatSpan {
                start: p
                    .sugarcoat_start
                    .saturating_add(scheme_start.saturating_sub(p.scheme_start)),
                length: scheme_length,
            })
        } else {
            Some(SugarcoatSpan {
                start: p.sugarcoat_start,
                length: p.sugarcoat_end.saturating_sub(p.sugarcoat_start),
            })
        }
    }
}

fn innermost<C, S>(
    pairs: &[SugarcoatSpanPair],
    contains: C,
    size_of: S,
) -> Option<&SugarcoatSpanPair>
where
    C: Fn(&SugarcoatSpanPair) -> bool,
    S: Fn(&SugarcoatSpanPair) -> u32,
{
    let mut best: Option<&SugarcoatSpanPair> = None;
    let mut best_size = u32::MAX;
    for p in pairs {
        if !contains(p) {
            continue;
        }
        let sz = size_of(p);
        if best.is_none() || sz < best_size {
            best = Some(p);
            best_size = sz;
        }
    }
    best
}

fn collect_pairs(sugarcoat: &Node, scheme: &Node, out: &mut Vec<SugarcoatSpanPair>) {
    match (sugarcoat, scheme) {
        (Node::Atom(s), Node::Atom(c)) => {
            if let (Some(ss), Some(cs)) = (s.span, c.span) {
                let exact = s.atom == c.atom
                    && s.is_str.unwrap_or(false) == c.is_str.unwrap_or(false)
                    && ss[1].saturating_sub(ss[0]) == cs[1].saturating_sub(cs[0]);
                out.push(SugarcoatSpanPair {
                    sugarcoat_start: ss[0],
                    sugarcoat_end: ss[1],
                    scheme_start: cs[0],
                    scheme_end: cs[1],
                    exact,
                });
            }
        }
        (Node::List(s), Node::List(c)) => {
            if let (Some(ss), Some(cs)) = (s.span, c.span) {
                out.push(SugarcoatSpanPair {
                    sugarcoat_start: ss[0],
                    sugarcoat_end: ss[1],
                    scheme_start: cs[0],
                    scheme_end: cs[1],
                    exact: false,
                });
            }
            if s.list.len() == c.list.len() {
                for (a, b) in s.list.iter().zip(&c.list) {
                    collect_pairs(a, b, out);
                }
            }
        }
        _ => {}
    }
}

/// Align a Sugarcoat buffer against its own canonical Scheme reprint.
pub fn align_sugarcoat_scheme(src: &str) -> Result<AlignResult, SugarcoatError> {
    let sugarcoat_forms = read_sugarcoat(src)?;
    let scheme = print_scheme_forms(&sugarcoat_forms);
    let scheme_forms = parse_sexprs(&scheme)?;
    if scheme_forms.len() != sugarcoat_forms.len() {
        return Err(SugarcoatError::AlignMismatch {
            sugarcoat: sugarcoat_forms.len(),
            scheme: scheme_forms.len(),
        });
    }
    let mut pairs = Vec::new();
    for (s, c) in sugarcoat_forms.iter().zip(&scheme_forms) {
        collect_pairs(s, c, &mut pairs);
    }
    Ok(AlignResult { scheme, pairs })
}
