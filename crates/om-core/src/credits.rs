//! REST contracts for the optional shared model credit pool.

use crate::ids::{MemberId, SessionId, TurnId};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Limit amounts to the range represented exactly by JSON clients using JavaScript.
pub const MAX_CREDIT_UNITS: i64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AddCreditBatch {
    /// Stable receipt reference. Repeating the same request is safe.
    pub reference: String,
    pub units: i64,
    /// Optional expiration time in Unix milliseconds.
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CreditBatchReceipt {
    pub reference: String,
    pub units: i64,
    pub expires_at: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetCreditCap {
    pub units: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MemberCredits {
    pub member_id: MemberId,
    /// Cumulative settled charges plus outstanding reservations.
    pub committed: i64,
    pub cap: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CreditPool {
    /// Unexpired and currently unreserved units.
    pub available: i64,
    /// Measured overage not yet covered by a batch. New deposits pay this first.
    pub debt: i64,
    pub me: MemberCredits,
    /// Only space administrators and owners can see other members' usage.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub members: Option<Vec<MemberCredits>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, TS)]
#[ts(export)]
pub struct ModelTokenUsage {
    #[ts(type = "number")]
    pub input: u64,
    #[ts(type = "number")]
    pub output: u64,
    #[ts(type = "number")]
    pub cache_read: u64,
    #[ts(type = "number")]
    pub cache_write: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum CreditCallState {
    Held,
    Measured,
    Rejected,
    Unverified,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct CreditCall {
    pub id: String,
    pub member_id: MemberId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub provider: String,
    pub model: String,
    pub reserved: i64,
    pub charged: Option<i64>,
    pub state: CreditCallState,
    pub usage: Option<ModelTokenUsage>,
    pub created_at: i64,
    pub settled_at: Option<i64>,
}
