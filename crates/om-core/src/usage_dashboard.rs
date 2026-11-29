//! Space-scoped usage reports and credential-free proxy routing snapshots.

use crate::credits::{CreditCallState, ModelTokenUsage};
use crate::ids::MemberId;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Start inclusive and end exclusive. Without dates, report the last seven UTC days.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UsageFilter {
    pub from_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub member_id: Option<MemberId>,
    pub provider: Option<String>,
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageTotals {
    #[ts(type = "number")]
    pub measured: u64,
    #[ts(type = "number")]
    pub held: u64,
    #[ts(type = "number")]
    pub rejected: u64,
    #[ts(type = "number")]
    pub unverified: u64,
    /// Includes the retained reservation for unverified calls.
    #[ts(type = "number")]
    pub charged: i64,
    /// Outstanding reservations, excluded from charged.
    #[ts(type = "number")]
    pub pending: i64,
    /// Only confirmed measurements contribute tokens.
    pub tokens: ModelTokenUsage,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageModel {
    pub provider: String,
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ModelUsageRow {
    pub model: UsageModel,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct MemberUsageRow {
    pub member_id: MemberId,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct DailyUsageRow {
    /// UTC calendar day start, in Unix milliseconds.
    #[ts(type = "number")]
    pub day: i64,
    pub totals: UsageTotals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageReceipt {
    #[ts(type = "number")]
    pub created_at: i64,
    pub member_id: MemberId,
    pub model: UsageModel,
    pub state: CreditCallState,
    #[ts(type = "number")]
    pub reserved: i64,
    #[ts(type = "number | null")]
    pub charged: Option<i64>,
    pub tokens: Option<ModelTokenUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageReport {
    #[ts(type = "number")]
    pub from_ms: i64,
    #[ts(type = "number")]
    pub until_ms: i64,
    pub totals: UsageTotals,
    pub days: Vec<DailyUsageRow>,
    pub models: Vec<ModelUsageRow>,
    pub members: Vec<MemberUsageRow>,
    /// Models used by the visible members in the period, before the model filter.
    pub model_choices: Vec<UsageModel>,
    /// Recent visible records, with no session, turn or request identifiers.
    pub recent: Vec<UsageReceipt>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageAccount {
    pub member_id: MemberId,
    pub display_name: String,
    #[ts(type = "number")]
    pub committed: i64,
    #[ts(type = "number | null")]
    pub cap: Option<i64>,
    pub can_set_cap: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum PlanAvailability {
    /// First eligible credential in the proxy's selection order.
    Preferred,
    Standby,
    Cooldown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct PlanSlot {
    /// One-based position. Configuration labels and credentials stay server-side.
    pub position: u8,
    pub status: PlanAvailability,
    /// Earliest time the proxy will retry this slot, independent of provider balance.
    #[ts(type = "number | null")]
    pub retry_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ProviderPlanStatus {
    pub provider: String,
    pub metered: bool,
    /// A single-key provider has no failover slots.
    pub slots: Vec<PlanSlot>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct UsageDashboard {
    #[ts(type = "number")]
    pub as_of: i64,
    pub metering_enabled: bool,
    pub can_view_members: bool,
    #[ts(type = "number")]
    pub available: i64,
    #[ts(type = "number")]
    pub debt: i64,
    pub accounts: Vec<UsageAccount>,
    pub report: UsageReport,
    pub providers: Vec<ProviderPlanStatus>,
}
