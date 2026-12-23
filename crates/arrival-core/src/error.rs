use arrival_syntax::{ArrivalSyntaxError, Span};
use serde::{Deserialize, Serialize};
use std::fmt;

/// Typed error surface for the Arrival Rust core runtime.
///
/// Every variant carries a human-readable `message`, an optional half-open UTF-16
/// source `span`, and an optional teaching `hint` (errors-as-doors).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ArrivalError {
    Syntax {
        code: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    NumericOverflow {
        op: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    TypeError {
        expected: String,
        got: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    UnboundVariable {
        name: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    RedefinitionError {
        name: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    ContractPurityError {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    RegionEscapeError {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    RegionIncompleteError {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    RunDisposedError {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    ProhibitedDynamics {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    BudgetExceeded {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    Aborted {
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    SchemeRaise {
        value_repr: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
    Door {
        door_code: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        span: Option<Span>,
        #[serde(skip_serializing_if = "Option::is_none")]
        hint: Option<String>,
    },
}

impl ArrivalError {
    pub fn syntax(message: impl Into<String>) -> Self {
        Self::Syntax {
            code: "E-SYNTAX".to_string(),
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn syntax_with_code(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Syntax {
            code: code.into(),
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn numeric_overflow(op: impl Into<String>, message: impl Into<String>) -> Self {
        Self::NumericOverflow {
            op: op.into(),
            message: message.into(),
            span: None,
            hint: Some(
                "use inexact operands (e.g. 1.0 or exact->inexact) if floating-point approximation is acceptable"
                    .to_string(),
            ),
        }
    }

    pub fn type_error(
        expected: impl Into<String>,
        got: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        Self::TypeError {
            expected: expected.into(),
            got: got.into(),
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn unbound(name: impl Into<String>) -> Self {
        let name = name.into();
        let message = format!("unbound variable: {name}");
        Self::UnboundVariable {
            name,
            message,
            span: None,
            hint: None,
        }
    }

    pub fn redefinition(name: impl Into<String>) -> Self {
        let name = name.into();
        let message = format!("cannot redefine immutable binding: {name}");
        Self::RedefinitionError {
            name,
            message,
            span: None,
            hint: None,
        }
    }

    pub fn door(message: impl Into<String>) -> Self {
        Self::Door {
            door_code: "E-DOOR".to_string(),
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn door_with_code(door_code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Door {
            door_code: door_code.into(),
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn host_call_budget_exceeded(limit: u64) -> Self {
        Self::Door {
            door_code: "E-HOST-CALL-BUDGET".to_string(),
            message: format!("host call budget exceeded ({limit} live call(s))"),
            span: None,
            hint: Some(
                "reduce live host/tool calls in this step, batch lookups, or raise host_call_budget"
                    .to_string(),
            ),
        }
    }

    pub fn symbol(&self) -> Option<&str> {
        match self {
            Self::UnboundVariable { name, .. } | Self::RedefinitionError { name, .. } => {
                Some(name.as_str())
            }
            _ => None,
        }
    }

    pub fn budget_exceeded(message: impl Into<String>) -> Self {
        Self::BudgetExceeded {
            message: message.into(),
            span: None,
            hint: None,
        }
    }

    pub fn code(&self) -> &str {
        match self {
            Self::Syntax { code, .. } => code.as_str(),
            Self::NumericOverflow { .. } => "E-NUMERIC-OVERFLOW",
            Self::TypeError { .. } => "E-TYPE-ERROR",
            Self::UnboundVariable { .. } => "E-UNBOUND",
            Self::RedefinitionError { .. } => "E-REDEFINE",
            Self::ContractPurityError { .. } => "E-CONTRACT-PURITY",
            Self::RegionEscapeError { .. } => "E-REGION-ESCAPE",
            Self::RegionIncompleteError { .. } => "E-REGION-INCOMPLETE",
            Self::RunDisposedError { .. } => "E-RUN-DISPOSED",
            Self::ProhibitedDynamics { .. } => "E-PROHIBITED-DYNAMICS",
            Self::BudgetExceeded { .. } => "E-BUDGET-EXCEEDED",
            Self::Aborted { .. } => "E-ABORTED",
            Self::SchemeRaise { .. } => "E-SCHEME-RAISE",
            Self::Door { door_code, .. } => door_code.as_str(),
        }
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Syntax { message, .. }
            | Self::NumericOverflow { message, .. }
            | Self::TypeError { message, .. }
            | Self::UnboundVariable { message, .. }
            | Self::RedefinitionError { message, .. }
            | Self::ContractPurityError { message, .. }
            | Self::RegionEscapeError { message, .. }
            | Self::RegionIncompleteError { message, .. }
            | Self::RunDisposedError { message, .. }
            | Self::ProhibitedDynamics { message, .. }
            | Self::BudgetExceeded { message, .. }
            | Self::Aborted { message, .. }
            | Self::SchemeRaise { message, .. }
            | Self::Door { message, .. } => message.as_str(),
        }
    }

    pub fn span(&self) -> Option<Span> {
        match self {
            Self::Syntax { span, .. }
            | Self::NumericOverflow { span, .. }
            | Self::TypeError { span, .. }
            | Self::UnboundVariable { span, .. }
            | Self::RedefinitionError { span, .. }
            | Self::ContractPurityError { span, .. }
            | Self::RegionEscapeError { span, .. }
            | Self::RegionIncompleteError { span, .. }
            | Self::RunDisposedError { span, .. }
            | Self::ProhibitedDynamics { span, .. }
            | Self::BudgetExceeded { span, .. }
            | Self::Aborted { span, .. }
            | Self::SchemeRaise { span, .. }
            | Self::Door { span, .. } => *span,
        }
    }

    pub fn hint(&self) -> Option<&str> {
        match self {
            Self::Syntax { hint, .. }
            | Self::NumericOverflow { hint, .. }
            | Self::TypeError { hint, .. }
            | Self::UnboundVariable { hint, .. }
            | Self::RedefinitionError { hint, .. }
            | Self::ContractPurityError { hint, .. }
            | Self::RegionEscapeError { hint, .. }
            | Self::RegionIncompleteError { hint, .. }
            | Self::RunDisposedError { hint, .. }
            | Self::ProhibitedDynamics { hint, .. }
            | Self::BudgetExceeded { hint, .. }
            | Self::Aborted { hint, .. }
            | Self::SchemeRaise { hint, .. }
            | Self::Door { hint, .. } => hint.as_deref(),
        }
    }

    pub fn with_span(mut self, new_span: Span) -> Self {
        match &mut self {
            Self::Syntax { span, .. }
            | Self::NumericOverflow { span, .. }
            | Self::TypeError { span, .. }
            | Self::UnboundVariable { span, .. }
            | Self::RedefinitionError { span, .. }
            | Self::ContractPurityError { span, .. }
            | Self::RegionEscapeError { span, .. }
            | Self::RegionIncompleteError { span, .. }
            | Self::RunDisposedError { span, .. }
            | Self::ProhibitedDynamics { span, .. }
            | Self::BudgetExceeded { span, .. }
            | Self::Aborted { span, .. }
            | Self::SchemeRaise { span, .. }
            | Self::Door { span, .. } => *span = Some(new_span),
        }
        self
    }

    pub fn with_hint(mut self, new_hint: impl Into<String>) -> Self {
        match &mut self {
            Self::Syntax { hint, .. }
            | Self::NumericOverflow { hint, .. }
            | Self::TypeError { hint, .. }
            | Self::UnboundVariable { hint, .. }
            | Self::RedefinitionError { hint, .. }
            | Self::ContractPurityError { hint, .. }
            | Self::RegionEscapeError { hint, .. }
            | Self::RegionIncompleteError { hint, .. }
            | Self::RunDisposedError { hint, .. }
            | Self::ProhibitedDynamics { hint, .. }
            | Self::BudgetExceeded { hint, .. }
            | Self::Aborted { hint, .. }
            | Self::SchemeRaise { hint, .. }
            | Self::Door { hint, .. } => *hint = Some(new_hint.into()),
        }
        self
    }
}

impl fmt::Display for ArrivalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}", self.code(), self.message())
    }
}

impl std::error::Error for ArrivalError {}

impl From<ArrivalSyntaxError> for ArrivalError {
    fn from(err: ArrivalSyntaxError) -> Self {
        Self::Syntax {
            code: err.code,
            message: err.message,
            span: Some(err.span),
            hint: err.hint,
        }
    }
}
