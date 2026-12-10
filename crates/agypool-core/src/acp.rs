use serde_json::Value;

/// High-level ACP JSON-RPC lifecycle method classification.
///
/// `agypool` inspects only session lifecycle methods and passes all other
/// ACP frames through unmodified.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpMethodKind {
    Initialize,
    Authenticate,
    SessionNew,
    SessionResume,
    SessionLoad,
    SessionFork,
    PassThrough,
}

impl AcpMethodKind {
    #[must_use]
    pub fn classify(method: &str) -> Self {
        match method {
            "initialize" => Self::Initialize,
            "authenticate" => Self::Authenticate,
            "session/new" => Self::SessionNew,
            "session/resume" => Self::SessionResume,
            "session/load" => Self::SessionLoad,
            "session/fork" => Self::SessionFork,
            _ => Self::PassThrough,
        }
    }
}

/// Upstream error signal passively observed on ACP JSON-RPC or stderr frames.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedErrorSignal {
    QuotaExhausted { message: String },
    TosViolation { message: String },
    AuthRequired { message: String },
}

/// Extracts `sessionId` (or `sourceSessionId` for forks) from JSON-RPC `params`.
#[must_use]
pub fn extract_param_session_id(frame: &Value) -> Option<&str> {
    let params = frame.get("params")?;
    params
        .get("sessionId")
        .or_else(|| params.get("sourceSessionId"))
        .and_then(Value::as_str)
}

/// Extracts `sessionId` from a JSON-RPC `session/new` or `session/fork` response.
#[must_use]
pub fn extract_result_session_id(frame: &Value) -> Option<&str> {
    frame
        .get("result")
        .and_then(|r| r.get("sessionId"))
        .and_then(Value::as_str)
}

/// Extracts a model slug hint from `session/new` params if supplied by the client.
#[must_use]
pub fn extract_param_model_slug(frame: &Value) -> Option<&str> {
    let params = frame.get("params")?;
    params
        .get("model")
        .or_else(|| params.get("modelId"))
        .and_then(Value::as_str)
}

/// Passively inspects an upstream JSON-RPC error object or stderr line for actionable pool signals.
#[must_use]
pub fn classify_error_text(text: &str) -> Option<ObservedErrorSignal> {
    let lower = text.to_ascii_lowercase();
    if lower.contains("tos_violation")
        || lower.contains("disabled in this account for violation")
        || lower.contains("disabled in this account for violating")
    {
        return Some(ObservedErrorSignal::TosViolation {
            message: text.trim().to_string(),
        });
    }
    if lower.contains("quota_exhausted")
        || lower.contains("resource_exhausted")
        || lower.contains("individual quota reached")
        || lower.contains("rate limit")
        || lower.contains("usage limit")
    {
        return Some(ObservedErrorSignal::QuotaExhausted {
            message: text.trim().to_string(),
        });
    }
    if lower.contains("no browser is available here")
        || lower.contains("sign in to antigravity")
        || lower.contains("authentication required")
        || lower.contains("verify your account to continue")
    {
        return Some(ObservedErrorSignal::AuthRequired {
            message: text.trim().to_string(),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        AcpMethodKind, ObservedErrorSignal, classify_error_text, extract_param_session_id,
        extract_result_session_id,
    };

    #[test]
    fn classifies_session_lifecycle_methods() {
        assert_eq!(
            AcpMethodKind::classify("initialize"),
            AcpMethodKind::Initialize
        );
        assert_eq!(
            AcpMethodKind::classify("session/new"),
            AcpMethodKind::SessionNew
        );
        assert_eq!(
            AcpMethodKind::classify("session/resume"),
            AcpMethodKind::SessionResume
        );
        assert_eq!(
            AcpMethodKind::classify("session/load"),
            AcpMethodKind::SessionLoad
        );
        assert_eq!(
            AcpMethodKind::classify("session/fork"),
            AcpMethodKind::SessionFork
        );
        assert_eq!(
            AcpMethodKind::classify("session/prompt"),
            AcpMethodKind::PassThrough
        );
    }

    #[test]
    fn extracts_session_ids_from_params_and_results() {
        let req = json!({"jsonrpc": "2.0", "id": 1, "method": "session/resume", "params": {"sessionId": "s-42"}});
        assert_eq!(extract_param_session_id(&req), Some("s-42"));

        let resp = json!({"jsonrpc": "2.0", "id": 1, "result": {"sessionId": "s-99"}});
        assert_eq!(extract_result_session_id(&resp), Some("s-99"));
    }

    #[test]
    fn classifies_upstream_error_signals() {
        assert!(matches!(
            classify_error_text(
                "403 PERMISSION_DENIED: TOS_VIOLATION This service has been disabled in this account for violation"
            ),
            Some(ObservedErrorSignal::TosViolation { .. })
        ));
        assert!(matches!(
            classify_error_text("429 RESOURCE_EXHAUSTED: Individual quota reached"),
            Some(ObservedErrorSignal::QuotaExhausted { .. })
        ));
        assert!(matches!(
            classify_error_text("No browser is available here to complete sign-in"),
            Some(ObservedErrorSignal::AuthRequired { .. })
        ));
        assert_eq!(classify_error_text("normal log message"), None);
    }
}
