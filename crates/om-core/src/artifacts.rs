//! Versioned copies of files explicitly published from a session's managed worktree.

use crate::ids::{MemberId, SessionId};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub const MAX_ARTIFACT_BYTES: u32 = 1 << 20;

#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct PublishArtifact {
    pub session_id: SessionId,
    pub path: String,
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(as = "Option<String>", optional)]
    pub notes: String,
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub labels: Vec<String>,
}

#[derive(Debug, Deserialize, TS)]
#[serde(deny_unknown_fields)]
#[ts(export)]
pub struct PublishArtifactVersion {
    /// Latest version the publisher saw before submitting.
    pub base_version: u32,
    #[serde(default)]
    #[ts(as = "Option<String>", optional)]
    pub notes: String,
    #[serde(default)]
    #[ts(as = "Option<Vec<String>>", optional)]
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArtifactVersion {
    pub version: u32,
    pub published_by: MemberId,
    pub author_name: String,
    #[ts(type = "number")]
    pub created_at: i64,
    pub notes: String,
    pub labels: Vec<String>,
    pub size: u32,
    pub media_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArtifactSummary {
    pub id: String,
    pub session_id: SessionId,
    /// Relative to the source worktree. It is never resolved on download.
    pub path: String,
    pub title: String,
    pub private: bool,
    pub latest: ArtifactVersion,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArtifactPage {
    pub artifacts: Vec<ArtifactSummary>,
    pub has_more: bool,
}

#[derive(Debug, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct ArtifactVersions {
    pub versions: Vec<ArtifactVersion>,
    pub has_more: bool,
}
