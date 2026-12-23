use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Unified structured error codes across all SkillScene subsystems and CLI outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[allow(non_camel_case_types)]
pub enum ErrorCode {
    E_TARGET_CONFLICT,
    E_SHARED_DIR_IMPACT,
    E_CAPABILITY_VIOLATION,
    E_BUDGET_EXCEEDED,
    E_TRACKED_FILE_MUTATION,
    E_HELD_BACK_REMOVALS,
    E_INVALID_CONFIG,
    E_NOT_FOUND,
    E_IO,
    E_INTERNAL,
}

impl ErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::E_TARGET_CONFLICT => "E_TARGET_CONFLICT",
            Self::E_SHARED_DIR_IMPACT => "E_SHARED_DIR_IMPACT",
            Self::E_CAPABILITY_VIOLATION => "E_CAPABILITY_VIOLATION",
            Self::E_BUDGET_EXCEEDED => "E_BUDGET_EXCEEDED",
            Self::E_TRACKED_FILE_MUTATION => "E_TRACKED_FILE_MUTATION",
            Self::E_HELD_BACK_REMOVALS => "E_HELD_BACK_REMOVALS",
            Self::E_INVALID_CONFIG => "E_INVALID_CONFIG",
            Self::E_NOT_FOUND => "E_NOT_FOUND",
            Self::E_IO => "E_IO",
            Self::E_INTERNAL => "E_INTERNAL",
        }
    }

    pub const fn exit_code(self) -> i32 {
        match self {
            Self::E_TARGET_CONFLICT => 10,
            Self::E_SHARED_DIR_IMPACT => 11,
            Self::E_CAPABILITY_VIOLATION => 12,
            Self::E_BUDGET_EXCEEDED => 13,
            Self::E_TRACKED_FILE_MUTATION => 14,
            Self::E_HELD_BACK_REMOVALS => 15,
            Self::E_INVALID_CONFIG => 2,
            Self::E_NOT_FOUND => 3,
            Self::E_IO => 4,
            Self::E_INTERNAL => 1,
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Machine-readable error item returned in `JsonEnvelope.errors`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorDetail {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

impl ErrorDetail {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn with_details(mut self, details: serde_json::Value) -> Self {
        self.details = Some(details);
        self
    }
}

/// Uniform JSON response envelope for every `--json` CLI command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JsonEnvelope<T> {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<T>,
    pub warnings: Vec<String>,
    pub errors: Vec<ErrorDetail>,
    pub next_actions: Vec<String>,
}

impl<T> JsonEnvelope<T> {
    pub fn success(data: T) -> Self {
        Self {
            ok: true,
            data: Some(data),
            warnings: Vec::new(),
            errors: Vec::new(),
            next_actions: Vec::new(),
        }
    }

    pub fn failure(err: &AppError) -> Self {
        Self {
            ok: false,
            data: None,
            warnings: Vec::new(),
            errors: vec![err.to_detail()],
            next_actions: Vec::new(),
        }
    }

    pub fn failure_with_details(errors: Vec<ErrorDetail>) -> Self {
        Self {
            ok: false,
            data: None,
            warnings: Vec::new(),
            errors,
            next_actions: Vec::new(),
        }
    }

    pub fn with_warning(mut self, warning: impl Into<String>) -> Self {
        self.warnings.push(warning.into());
        self
    }

    pub fn with_warnings<I, S>(mut self, warnings: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.warnings.extend(warnings.into_iter().map(Into::into));
        self
    }

    pub fn with_next_action(mut self, action: impl Into<String>) -> Self {
        self.next_actions.push(action.into());
        self
    }

    pub fn with_next_actions<I, S>(mut self, actions: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.next_actions
            .extend(actions.into_iter().map(Into::into));
        self
    }
}

/// Core application error type across all SkillScene modules.
#[derive(Debug, Error)]
pub enum AppError {
    #[error("{code}: {message}")]
    Coded {
        code: ErrorCode,
        message: String,
        hint: Option<String>,
        details: Option<serde_json::Value>,
    },
    #[error("E_IO: {0}")]
    Io(#[from] std::io::Error),
    #[error("E_INTERNAL: database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("E_INVALID_CONFIG: yaml error: {0}")]
    Yaml(#[from] serde_yaml::Error),
    #[error("E_INVALID_CONFIG: json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("E_IO: directory walk error: {0}")]
    WalkDir(#[from] walkdir::Error),
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self::Coded {
            code,
            message: message.into(),
            hint: None,
            details: None,
        }
    }

    pub fn with_hint(
        code: ErrorCode,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self::Coded {
            code,
            message: message.into(),
            hint: Some(hint.into()),
            details: None,
        }
    }

    pub fn with_details(
        code: ErrorCode,
        message: impl Into<String>,
        hint: Option<String>,
        details: serde_json::Value,
    ) -> Self {
        Self::Coded {
            code,
            message: message.into(),
            hint,
            details: Some(details),
        }
    }

    pub fn target_conflict(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::with_hint(ErrorCode::E_TARGET_CONFLICT, message, hint)
    }

    pub fn shared_dir_impact(
        message: impl Into<String>,
        affected_tools: &[String],
        shared_dir: &str,
    ) -> Self {
        Self::with_details(
            ErrorCode::E_SHARED_DIR_IMPACT,
            message,
            Some("Re-run with --shared after confirming impact on all affected tools.".to_string()),
            serde_json::json!({
                "shared_dir": shared_dir,
                "affected_tools": affected_tools,
            }),
        )
    }

    pub fn capability_violation(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::with_hint(ErrorCode::E_CAPABILITY_VIOLATION, message, hint)
    }

    pub fn budget_exceeded(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::with_hint(ErrorCode::E_BUDGET_EXCEEDED, message, hint)
    }

    pub fn tracked_file_mutation(message: impl Into<String>, hint: impl Into<String>) -> Self {
        Self::with_hint(ErrorCode::E_TRACKED_FILE_MUTATION, message, hint)
    }

    pub fn held_back_removals(skill_id: &str, removed_files: &[String]) -> Self {
        Self::with_details(
            ErrorCode::E_HELD_BACK_REMOVALS,
            format!(
                "Upstream update for skill '{}' deletes {} existing file(s); held back for confirmation",
                skill_id,
                removed_files.len()
            ),
            Some(
                "Review the removed files and re-run update with allow_removals enabled to apply."
                    .to_string(),
            ),
            serde_json::json!({
                "skill_id": skill_id,
                "removed_files": removed_files,
            }),
        )
    }

    pub fn invalid_config(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::E_INVALID_CONFIG, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::E_NOT_FOUND, message)
    }

    pub fn io_msg(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::E_IO, message)
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::E_INTERNAL, message)
    }

    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Coded { code, .. } => *code,
            Self::Io(_) | Self::WalkDir(_) => ErrorCode::E_IO,
            Self::Db(_) => ErrorCode::E_INTERNAL,
            Self::Yaml(_) | Self::Json(_) => ErrorCode::E_INVALID_CONFIG,
        }
    }

    pub fn hint(&self) -> Option<&str> {
        match self {
            Self::Coded { hint, .. } => hint.as_deref(),
            _ => None,
        }
    }

    pub fn details(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Coded { details, .. } => details.as_ref(),
            _ => None,
        }
    }

    pub fn exit_code(&self) -> i32 {
        self.code().exit_code()
    }

    pub fn to_detail(&self) -> ErrorDetail {
        match self {
            Self::Coded {
                code,
                message,
                hint,
                details,
            } => ErrorDetail {
                code: *code,
                message: message.clone(),
                hint: hint.clone(),
                details: details.clone(),
            },
            other => ErrorDetail {
                code: other.code(),
                message: other.to_string(),
                hint: None,
                details: None,
            },
        }
    }
}

pub type Result<T> = std::result::Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_code_serializes_as_screaming_snake_case() {
        let json = serde_json::to_string(&ErrorCode::E_CAPABILITY_VIOLATION).unwrap();
        assert_eq!(json, "\"E_CAPABILITY_VIOLATION\"");
        let parsed: ErrorCode = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed, ErrorCode::E_CAPABILITY_VIOLATION);
    }

    #[test]
    fn json_envelope_round_trip() {
        let env = JsonEnvelope::success(serde_json::json!({"count": 3}))
            .with_warning("description exceeds 256B Codex guideline")
            .with_next_action("skillscene compile --dry-run");
        assert!(env.ok);
        assert_eq!(env.warnings.len(), 1);
        assert!(env.errors.is_empty());
        assert_eq!(env.next_actions.len(), 1);

        let err = AppError::held_back_removals("react-tips", &["old.md".to_string()]);
        let fail: JsonEnvelope<serde_json::Value> = JsonEnvelope::failure(&err);
        assert!(!fail.ok);
        assert!(fail.data.is_none());
        assert_eq!(fail.errors.len(), 1);
        assert_eq!(fail.errors[0].code, ErrorCode::E_HELD_BACK_REMOVALS);
        assert!(fail.errors[0].details.is_some());
    }
}
