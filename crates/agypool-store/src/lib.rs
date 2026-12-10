//! Persistence layer for `agypool` (SQLite WAL session affinity, accounts, quotas, and cooldowns).
//!
//! Phase 1 will back [`SessionAffinityStore`] with SQLite in WAL mode.

use std::collections::HashMap;

/// Maps ACP `session_id` values to the originating `account_id` to guarantee session affinity.
pub trait SessionAffinityStore {
    fn get_account_for_session(&self, session_id: &str) -> Option<String>;
    fn bind_session(&mut self, session_id: String, account_id: String);
}

/// In-memory reference implementation used for scaffolding and deterministic unit tests.
#[derive(Debug, Default)]
pub struct MemorySessionStore {
    sessions: HashMap<String, String>,
}

impl SessionAffinityStore for MemorySessionStore {
    fn get_account_for_session(&self, session_id: &str) -> Option<String> {
        self.sessions.get(session_id).cloned()
    }

    fn bind_session(&mut self, session_id: String, account_id: String) {
        self.sessions.insert(session_id, account_id);
    }
}

#[cfg(test)]
mod tests {
    use super::{MemorySessionStore, SessionAffinityStore};

    #[test]
    fn binds_and_resolves_session_affinity() {
        let mut store = MemorySessionStore::default();
        store.bind_session("sess-123".to_string(), "primary".to_string());
        assert_eq!(
            store.get_account_for_session("sess-123").as_deref(),
            Some("primary")
        );
        assert_eq!(store.get_account_for_session("unknown"), None);
    }
}
