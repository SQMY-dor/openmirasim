//! A member's outstanding decisions and updates, with permission-checked destinations.

use crate::ids::{ApprovalId, SessionId, TurnId};
use crate::issues::IssueStatus;
use crate::session::StopReason;
use crate::team::TeamTaskStatus;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum AttentionSource {
    Approval {
        session_id: SessionId,
        approval_id: ApprovalId,
    },
    Issue {
        number: u32,
        status: IssueStatus,
    },
    Turn {
        session_id: SessionId,
        turn_id: TurnId,
        reason: StopReason,
    },
    Task {
        room_id: String,
        thread_id: String,
        status: TeamTaskStatus,
    },
    Reply {
        room_id: String,
        thread_id: String,
        message_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttentionItem {
    pub id: String,
    /// A new issue revision or a later assistant result starts out unread.
    pub revision: String,
    #[ts(type = "number")]
    pub at: i64,
    pub title: String,
    pub context: String,
    pub read: bool,
    pub dismissed: bool,
    pub source: AttentionSource,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttentionCursor {
    #[ts(type = "number")]
    pub at: i64,
    pub id: String,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttentionPage {
    pub items: Vec<AttentionItem>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_before: Option<AttentionCursor>,
}

/// Counts saturate at 100, displayed as "99+".
#[derive(Debug, Default, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct AttentionCounts {
    pub actionable: u32,
    pub unread: u32,
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AttentionFilter {
    #[default]
    All,
    Actionable,
    Activity,
    Reply,
    Unread,
    Dismissed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum AttentionReceiptState {
    Read,
    Dismissed,
    Restore,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SetAttentionReceipt {
    pub id: String,
    pub revision: String,
    pub state: AttentionReceiptState,
}
