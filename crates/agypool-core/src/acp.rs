use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;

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

/// Zero-copy borrowed peek of top-level JSON-RPC 2.0 envelope fields.
///
/// Avoids allocating full `serde_json::Value` DOM trees for high-volume
/// streaming chunks (`session/update`) and multi-megabyte base64 attachments.
#[derive(Debug, Deserialize)]
pub struct EnvelopePeek<'a> {
    #[serde(borrow)]
    pub id: Option<&'a RawValue>,
    #[serde(borrow)]
    pub method: Option<&'a str>,
    #[serde(borrow)]
    pub params: Option<&'a RawValue>,
    #[serde(borrow)]
    pub result: Option<&'a RawValue>,
    #[serde(borrow)]
    pub error: Option<&'a RawValue>,
}

#[derive(Debug, Deserialize)]
struct ParamsSessionPeek<'a> {
    #[serde(rename = "sessionId")]
    session_id: Option<&'a str>,
    #[serde(rename = "sourceSessionId")]
    source_session_id: Option<&'a str>,
    model: Option<&'a str>,
    #[serde(rename = "modelId")]
    model_id: Option<&'a str>,
    #[serde(rename = "_meta")]
    meta: Option<MetaModelPeek<'a>>,
}

#[derive(Debug, Deserialize)]
struct MetaModelPeek<'a> {
    model: Option<&'a str>,
}

#[derive(Debug, Deserialize)]
struct ParamsModelSelectionPeek<'a> {
    #[serde(rename = "sessionId")]
    session_id: Option<&'a str>,
    #[serde(rename = "configId")]
    config_id: Option<&'a str>,
    #[serde(borrow)]
    value: Option<&'a RawValue>,
    #[serde(rename = "modelId")]
    model_id: Option<&'a str>,
}

/// ACP `configOptions` id Antigravity uses for its model selector.
pub const MODEL_CONFIG_ID: &str = "model";
/// ACP `configOptions` id Antigravity uses for its reasoning level (`low` .. `xhigh`).
pub const THOUGHT_LEVEL_CONFIG_ID: &str = "thought_level";

/// Model choice of an ACP session as far as `agypool` has observed it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionConfig {
    pub model: Option<String>,
    pub thought_level: Option<String>,
}

impl SessionConfig {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.thought_level.is_none()
    }
}

#[derive(Debug, Deserialize)]
struct ResultConfigOptionsPeek<'a> {
    #[serde(rename = "configOptions", borrow)]
    config_options: Option<Vec<ConfigOptionPeek<'a>>>,
}

#[derive(Debug, Deserialize)]
struct ConfigOptionPeek<'a> {
    id: Option<&'a str>,
    #[serde(rename = "currentValue", borrow)]
    current_value: Option<&'a RawValue>,
}

#[derive(Debug, Deserialize)]
struct ResultSessionPeek<'a> {
    #[serde(rename = "sessionId")]
    session_id: Option<&'a str>,
}

impl<'a> EnvelopePeek<'a> {
    /// Parses only the top-level JSON-RPC envelope fields without materializing nested payloads.
    pub fn parse(raw: &'a str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    #[must_use]
    pub fn id_key(&self) -> Option<String> {
        self.id.map(|raw| raw.get().trim().to_string())
    }

    #[must_use]
    pub fn method_kind(&self) -> Option<AcpMethodKind> {
        self.method.map(AcpMethodKind::classify)
    }

    #[must_use]
    pub fn param_session_id(&self) -> Option<&'a str> {
        let raw = self.params?.get();
        let peek: ParamsSessionPeek<'a> = serde_json::from_str(raw).ok()?;
        peek.session_id.or(peek.source_session_id)
    }

    #[must_use]
    pub fn param_model_slug(&self) -> Option<&'a str> {
        let raw = self.params?.get();
        let peek: ParamsSessionPeek<'a> = serde_json::from_str(raw).ok()?;
        peek.model
            .or(peek.model_id)
            .or_else(|| peek.meta.and_then(|m| m.model))
    }

    /// Returns `(session_id, change)` when this client frame changes a session's model or
    /// reasoning level.
    ///
    /// ACP clients pick these *after* `session/new`: T3 Code sends
    /// `session/set_config_option {configId: "model" | "thought_level", value}`; older clients
    /// send `session/set_model {modelId}`.
    #[must_use]
    pub fn session_config_change(&self) -> Option<(&'a str, SessionConfig)> {
        let method = self.method?;
        if method != "session/set_config_option" && method != "session/set_model" {
            return None;
        }
        let peek: ParamsModelSelectionPeek<'a> = serde_json::from_str(self.params?.get()).ok()?;
        let session_id = peek.session_id?;
        let mut change = SessionConfig::default();
        if method == "session/set_model" {
            change.model = Some(peek.model_id?.to_string());
        } else {
            let value = serde_json::from_str::<String>(peek.value?.get()).ok()?;
            match peek.config_id? {
                MODEL_CONFIG_ID => change.model = Some(value),
                THOUGHT_LEVEL_CONFIG_ID => change.thought_level = Some(value),
                _ => return None,
            }
        }
        Some((session_id, change))
    }

    /// Model and reasoning level advertised in a `session/new` (or resume) result.
    ///
    /// Clients only send `set_config_option` for non-default choices, so the defaults are visible
    /// only here.
    #[must_use]
    pub fn result_session_config(&self) -> SessionConfig {
        let Some(options) = self
            .result
            .and_then(|r| serde_json::from_str::<ResultConfigOptionsPeek<'a>>(r.get()).ok())
            .and_then(|p| p.config_options)
        else {
            return SessionConfig::default();
        };
        let value_of = |id: &str| {
            options
                .iter()
                .find(|o| o.id == Some(id))
                .and_then(|o| o.current_value)
                .and_then(|v| serde_json::from_str::<String>(v.get()).ok())
        };
        SessionConfig {
            model: value_of(MODEL_CONFIG_ID),
            thought_level: value_of(THOUGHT_LEVEL_CONFIG_ID),
        }
    }

    #[must_use]
    pub fn result_session_id(&self) -> Option<&'a str> {
        let raw = self.result?.get();
        let peek: ResultSessionPeek<'a> = serde_json::from_str(raw).ok()?;
        peek.session_id
    }
}

/// Fast byte pre-check: returns `true` when an upstream stdout line is a plain
/// `session/update` notification that carries no `"error"` or server-initiated `"id"`,
/// allowing zero-parse pass-through at wire speed.
#[must_use]
pub fn is_fast_passthrough_notification(raw: &str) -> bool {
    raw.contains("\"session/update\"") && !raw.contains("\"error\"") && !raw.contains("\"id\"")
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
        .or_else(|| params.get("_meta").and_then(|m| m.get("model")))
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
        || lower.contains("eligibility check failed")
        || lower.contains("not eligible for antigravity")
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
        AcpMethodKind, EnvelopePeek, ObservedErrorSignal, SessionConfig, classify_error_text,
        extract_param_session_id, extract_result_session_id, is_fast_passthrough_notification,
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
    fn zero_copy_envelope_peek_extracts_fields_without_full_dom() {
        let req = r#"{"jsonrpc":"2.0","id":7,"method":"session/new","params":{"_meta":{"model":"gemini-4-neon"},"hugeBlob":"AAAA"}}"#;
        let peek = EnvelopePeek::parse(req).expect("peek req");
        assert_eq!(peek.id_key().as_deref(), Some("7"));
        assert_eq!(peek.method_kind(), Some(AcpMethodKind::SessionNew));
        assert_eq!(peek.param_model_slug(), Some("gemini-4-neon"));

        let resp = r#"{"jsonrpc":"2.0","id":"req-1","result":{"sessionId":"sess-77"}}"#;
        let peek_resp = EnvelopePeek::parse(resp).expect("peek resp");
        assert_eq!(peek_resp.id_key().as_deref(), Some("\"req-1\""));
        assert_eq!(peek_resp.result_session_id(), Some("sess-77"));

        let notif = r#"{"jsonrpc":"2.0","method":"session/update","params":{"delta":"hello"}}"#;
        assert!(is_fast_passthrough_notification(notif));
        assert!(!is_fast_passthrough_notification(resp));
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

    #[test]
    fn extracts_session_config_changes() {
        let cfg = r#"{"jsonrpc":"2.0","id":7,"method":"session/set_config_option","params":{"sessionId":"s1","configId":"model","value":"claude-opus-5-5"}}"#;
        assert_eq!(
            EnvelopePeek::parse(cfg).unwrap().session_config_change(),
            Some((
                "s1",
                SessionConfig {
                    model: Some("claude-opus-5-5".into()),
                    thought_level: None
                }
            ))
        );

        let thought = r#"{"jsonrpc":"2.0","id":8,"method":"session/set_config_option","params":{"sessionId":"s1","configId":"thought_level","value":"low"}}"#;
        assert_eq!(
            EnvelopePeek::parse(thought)
                .unwrap()
                .session_config_change(),
            Some((
                "s1",
                SessionConfig {
                    model: None,
                    thought_level: Some("low".into())
                }
            ))
        );

        let mode = r#"{"jsonrpc":"2.0","id":9,"method":"session/set_config_option","params":{"sessionId":"s1","configId":"mode","value":"plan"}}"#;
        assert_eq!(
            EnvelopePeek::parse(mode).unwrap().session_config_change(),
            None
        );

        let legacy = r#"{"jsonrpc":"2.0","id":10,"method":"session/set_model","params":{"sessionId":"s2","modelId":"gemini-4-carbon"}}"#;
        assert_eq!(
            EnvelopePeek::parse(legacy).unwrap().session_config_change(),
            Some((
                "s2",
                SessionConfig {
                    model: Some("gemini-4-carbon".into()),
                    thought_level: None
                }
            ))
        );

        let prompt = r#"{"jsonrpc":"2.0","id":11,"method":"session/prompt","params":{"sessionId":"s1","prompt":[]}}"#;
        assert_eq!(
            EnvelopePeek::parse(prompt).unwrap().session_config_change(),
            None
        );
    }

    #[test]
    fn reads_default_session_config_from_session_new_result() {
        let raw = r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","configOptions":[{"id":"thought_level","currentValue":"high"},{"id":"model","currentValue":"gemini-4-neon","options":[]}]}}"#;
        assert_eq!(
            EnvelopePeek::parse(raw).unwrap().result_session_config(),
            SessionConfig {
                model: Some("gemini-4-neon".into()),
                thought_level: Some("high".into())
            }
        );
        let bare = r#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1"}}"#;
        assert_eq!(
            EnvelopePeek::parse(bare).unwrap().result_session_config(),
            SessionConfig::default()
        );
    }
}
