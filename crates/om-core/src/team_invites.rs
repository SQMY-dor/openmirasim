//! Team invitations and optional approval of membership requests.

use crate::auth::{IssuedToken, Role};
use crate::ids::MemberId;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamInvite {
    pub id: String,
    pub role: Role,
    pub requires_approval: bool,
    pub max_uses: u32,
    /// Successful admissions. Submitting or approving a request consumes no seats.
    pub uses: u32,
    pub created_by: MemberId,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub revoked_at: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum TeamJoinStatus {
    Pending,
    Approved,
    Denied,
    Claimed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoinRequest {
    pub id: String,
    pub invite_id: String,
    pub display_name: String,
    pub role: Role,
    pub status: TeamJoinStatus,
    #[ts(type = "number")]
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamInvites {
    pub invites: Vec<TeamInvite>,
    pub requests: Vec<TeamJoinRequest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct CreateTeamInvite {
    pub role: Role,
    pub requires_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expires_in_hours: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub max_uses: Option<u32>,
}

/// The invite code is shown once, to its creator.
#[derive(Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct IssuedTeamInvite {
    pub invite: TeamInvite,
    pub code: String,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct SubmitTeamJoin {
    pub code: String,
    pub display_name: String,
    /// Independent client-generated secret: `omj_` plus 32 random bytes in lowercase hex.
    /// Reuse it when retrying this request. Only its hash is stored by the server.
    pub claim_secret: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct TeamJoinReceipt {
    pub id: String,
    pub status: TeamJoinStatus,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct DecideTeamJoin {
    pub approve: bool,
}

#[derive(Clone, Serialize, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct ClaimTeamJoin {
    pub claim_secret: String,
    /// Optional independent, cryptographically random device secret. Retaining it before
    /// claiming lets a client recover from a lost HTTP response without issuing another token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub device_secret: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(tag = "status", rename_all = "snake_case")]
#[ts(export)]
pub enum TeamJoinClaim {
    Pending,
    Denied,
    /// A previous claim succeeded. The server cannot re-display its secret.
    Claimed,
    Joined {
        issued: IssuedToken,
    },
}
