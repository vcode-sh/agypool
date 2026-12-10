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
            _ => Self::PassThrough,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::AcpMethodKind;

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
            AcpMethodKind::classify("session/prompt"),
            AcpMethodKind::PassThrough
        );
    }
}
