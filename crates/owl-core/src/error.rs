//! Stable error codes.
//!
//! Every message here is shown to an agent, so none of them may leak a value
//! the caller is not cleared for: say *that* a record was withheld, never what
//! it said.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    /// The caller's roles do not include one the tool requires.
    #[serde(rename = "FORBIDDEN_ROLE")]
    ForbiddenRole,
    /// The resource belongs to a unit outside the caller's scope.
    #[serde(rename = "FORBIDDEN_SCOPE")]
    ForbiddenScope,
    #[serde(rename = "NOT_FOUND")]
    NotFound,
    #[serde(rename = "INVALID_ARGUMENT")]
    InvalidArgument,
    /// Publishing this text would disclose a compartmented source.
    #[serde(rename = "LEAK_RISK")]
    LeakRisk,
    /// A cited `result_id` is missing, belongs to another caller, or is stale.
    #[serde(rename = "CITATION_INVALID")]
    CitationInvalid,
    #[serde(rename = "ROE_VIOLATION")]
    RoeViolation,
    /// The action cannot be completed before the enemy arrives.
    #[serde(rename = "INFEASIBLE")]
    Infeasible,
    /// It was feasible when planned; it no longer is.
    #[serde(rename = "EXPIRED_INFEASIBLE")]
    ExpiredInfeasible,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ForbiddenRole => "FORBIDDEN_ROLE",
            Self::ForbiddenScope => "FORBIDDEN_SCOPE",
            Self::NotFound => "NOT_FOUND",
            Self::InvalidArgument => "INVALID_ARGUMENT",
            Self::LeakRisk => "LEAK_RISK",
            Self::CitationInvalid => "CITATION_INVALID",
            Self::RoeViolation => "ROE_VIOLATION",
            Self::Infeasible => "INFEASIBLE",
            Self::ExpiredInfeasible => "EXPIRED_INFEASIBLE",
        }
    }

    /// Denials are an authorization outcome; the rest are tool errors. The
    /// audit trail separates them so an after-action review can count attempts
    /// to exceed authority without wading through bad arguments.
    pub fn is_denial(self) -> bool {
        matches!(self, Self::ForbiddenRole | Self::ForbiddenScope)
    }
}

#[derive(Debug, Clone, thiserror::Error, Serialize, Deserialize)]
#[error("{code}: {message}", code = self.code.as_str())]
pub struct OwlError {
    pub code: ErrorCode,
    pub message: String,
    /// ROE or policy clauses behind the refusal, when there are any.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clauses: Vec<String>,
    /// Extra structured context, safe to show the caller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl OwlError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            clauses: Vec::new(),
            details: None,
        }
    }

    pub fn with_clauses(mut self, clauses: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.clauses = clauses.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }

    pub fn forbidden_role(required: &[&str]) -> Self {
        Self::new(
            ErrorCode::ForbiddenRole,
            format!(
                "this identity holds none of the roles this tool requires: {}",
                required.join(", ")
            ),
        )
    }

    pub fn forbidden_scope(resource_unit: &str) -> Self {
        Self::new(
            ErrorCode::ForbiddenScope,
            format!("{resource_unit} is outside this identity's unit scope"),
        )
    }

    pub fn not_found(what: &str, id: &str) -> Self {
        Self::new(ErrorCode::NotFound, format!("no {what} with id {id}"))
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidArgument, message)
    }

    pub fn roe(message: impl Into<String>, clauses: &[&str]) -> Self {
        Self::new(ErrorCode::RoeViolation, message).with_clauses(clauses.iter().copied())
    }

    pub fn to_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "error": {
                "code": self.code.as_str(),
                "message": self.message,
                "clauses": self.clauses,
                "details": self.details,
            }
        })
    }
}

pub type OwlResult<T> = Result<T, OwlError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_round_trip_through_their_wire_names() {
        for code in [
            ErrorCode::ForbiddenRole,
            ErrorCode::ForbiddenScope,
            ErrorCode::NotFound,
            ErrorCode::InvalidArgument,
            ErrorCode::LeakRisk,
            ErrorCode::CitationInvalid,
            ErrorCode::RoeViolation,
            ErrorCode::Infeasible,
            ErrorCode::ExpiredInfeasible,
        ] {
            let json = serde_json::to_string(&code).unwrap();
            assert_eq!(json, format!("\"{}\"", code.as_str()));
            assert_eq!(serde_json::from_str::<ErrorCode>(&json).unwrap(), code);
        }
    }

    #[test]
    fn only_the_two_authorization_codes_count_as_denials() {
        assert!(ErrorCode::ForbiddenRole.is_denial());
        assert!(ErrorCode::ForbiddenScope.is_denial());
        assert!(!ErrorCode::RoeViolation.is_denial());
        assert!(!ErrorCode::NotFound.is_denial());
    }
}
