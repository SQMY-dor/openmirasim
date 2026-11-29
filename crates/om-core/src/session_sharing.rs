//! Per-session control, layered on top of space membership and roles.

use crate::ids::MemberId;
use crate::session::SessionConfig;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Set when creating a scoped session. Private visibility and requester-bound
/// control are immutable. Shared control never elevates a space viewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScopedSessionAccess {
    pub private: bool,
    pub shared: bool,
    pub requester_approvals_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct CreateTeamSession {
    pub config: SessionConfig,
    #[serde(default)]
    #[ts(as = "Option<bool>", optional)]
    pub shared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct SetSessionSharing {
    pub shared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct DecideSessionControl {
    pub granted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionControlRequest {
    pub member_id: MemberId,
    pub granted: bool,
}

/// Effective access for the authenticated member. Session owners see all
/// requests; other members see their own request only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct SessionAccess {
    pub scoped: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub owner_id: Option<MemberId>,
    pub private: bool,
    pub shared: bool,
    pub requester_approvals_only: bool,
    pub can_control: bool,
    pub can_approve: bool,
    pub can_manage: bool,
    pub requests: Vec<SessionControlRequest>,
}
