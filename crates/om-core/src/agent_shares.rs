//! Limited bearer access to one team assistant through the external ACP bridge.

use crate::event::SessionEvent;
use crate::ids::{MemberId, SessionId, TurnId};
use crate::session::SessionStatus;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const AGENT_SHARE_PREFIX: &str = "omag_";
pub const MAX_AGENT_PROMPT_CHARS: usize = 16_000;

/// Management view. Only issuance returns the bearer secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AgentShare {
    pub id: String,
    pub name: String,
    pub assistant_id: String,
    pub created_by: MemberId,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub expires_at: i64,
    pub max_sessions: u32,
    pub sessions_used: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct CreateAgentShare {
    pub name: String,
    pub assistant_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_sessions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expires_in_hours: Option<u32>,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct IssuedAgentShare {
    pub share: AgentShare,
    pub secret: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SharedAgentInfo {
    pub name: String,
    pub assistant_id: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SharedAgentSession {
    pub id: SessionId,
    pub status: SessionStatus,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct SharedAgentPrompt {
    pub text: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SharedAgentTurn {
    pub turn_id: TurnId,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SharedAgentEvents {
    pub events: Vec<SessionEvent>,
    /// Includes hidden events so polling always makes progress.
    #[ts(type = "number")]
    pub next_seq: u64,
    pub has_more: bool,
}
