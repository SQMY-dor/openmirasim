use super::members::get_member_in;
use super::session_sharing::{VISIBLE, require_scoped_actor_in};
use super::team::{authorize, bump, id};
use super::{Db, from_json, storage, to_json};
use om_core::artifacts::{
    ArtifactPage, ArtifactSummary, ArtifactVersion, ArtifactVersions, MAX_ARTIFACT_BYTES,
    PublishArtifact,
};
use om_core::auth::{Action, Principal};
use om_core::ids::{MemberId, SessionId};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

const PAGE_SIZE: usize = 48;
const VERSION_COLUMNS: &str = "v.version, v.published_by, v.author_name, v.created_at,
    v.notes, v.labels, v.size, v.media_type";

fn summary_query() -> String {
    format!(
        "SELECT a.id, a.session_id, a.source_path, a.title, COALESCE(sa.private, 0),
        {VERSION_COLUMNS} FROM team_artifacts a
        JOIN sessions ON sessions.id=a.session_id
        LEFT JOIN session_access sa ON sa.session_id=a.session_id
        JOIN team_artifact_versions v ON v.artifact_id=a.id AND v.version=a.current_version
        WHERE sessions.space_id=?1 AND {VISIBLE}"
    )
}

fn version_row(r: &Row<'_>, start: usize) -> rusqlite::Result<ArtifactVersion> {
    Ok(ArtifactVersion {
        version: r.get(start)?,
        published_by: MemberId(r.get(start + 1)?),
        author_name: r.get(start + 2)?,
        created_at: r.get(start + 3)?,
        notes: r.get(start + 4)?,
        labels: from_json(start + 5, &r.get::<_, String>(start + 5)?)?,
        size: r.get(start + 6)?,
        media_type: r.get(start + 7)?,
    })
}

fn summary_row(r: &Row<'_>) -> rusqlite::Result<ArtifactSummary> {
    Ok(ArtifactSummary {
        id: r.get(0)?,
        session_id: SessionId(r.get(1)?),
        path: r.get(2)?,
        title: r.get(3)?,
        private: r.get(4)?,
        latest: version_row(r, 5)?,
    })
}

fn visible_artifact(
    conn: &Connection,
    p: &Principal,
    artifact: &str,
) -> CoreResult<ArtifactSummary> {
    conn.query_row(
        &format!("{} AND a.id=?3", summary_query()),
        params![p.space_id.as_str(), p.member_id.as_str(), artifact],
        summary_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("产物".into()))
}

impl Db {
    pub(crate) async fn list_artifacts(
        &self,
        p: Principal,
        before: Option<String>,
        search: String,
    ) -> CoreResult<ArtifactPage> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            authorize(&tx, &p, Action::ViewSessions)?;
            let mut stmt = tx
                .prepare(&format!(
                    "{} AND (?3 IS NULL OR a.id < ?3)
                AND (?4='' OR instr(lower(a.title),lower(?4))>0
                OR instr(lower(a.source_path),lower(?4))>0 OR instr(lower(v.labels),lower(?4))>0)
                ORDER BY a.id DESC LIMIT ?5",
                    summary_query()
                ))
                .map_err(storage)?;
            let mut artifacts = stmt
                .query_map(
                    params![
                        p.space_id.as_str(),
                        p.member_id.as_str(),
                        before,
                        search,
                        PAGE_SIZE as i64 + 1
                    ],
                    summary_row,
                )
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            let has_more = artifacts.len() > PAGE_SIZE;
            artifacts.truncate(PAGE_SIZE);
            Ok(ArtifactPage {
                artifacts,
                has_more,
            })
        })
        .await
    }

    pub(crate) async fn artifact(
        &self,
        p: Principal,
        artifact: String,
    ) -> CoreResult<ArtifactSummary> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            authorize(&tx, &p, Action::ViewSessions)?;
            visible_artifact(&tx, &p, &artifact)
        })
        .await
    }

    pub(crate) async fn artifact_versions(
        &self,
        p: Principal,
        artifact: String,
        before: Option<u32>,
    ) -> CoreResult<ArtifactVersions> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            authorize(&tx, &p, Action::ViewSessions)?;
            visible_artifact(&tx, &p, &artifact)?;
            let mut stmt = tx.prepare(&format!("SELECT {VERSION_COLUMNS} FROM team_artifact_versions v
                WHERE artifact_id=?1 AND (?2 IS NULL OR version < ?2) ORDER BY version DESC LIMIT ?3"))
                .map_err(storage)?;
            let mut versions = stmt.query_map(params![artifact, before, PAGE_SIZE as i64 + 1], |r| version_row(r, 0))
                .map_err(storage)?.collect::<Result<Vec<_>, _>>().map_err(storage)?;
            let has_more = versions.len() > PAGE_SIZE;
            versions.truncate(PAGE_SIZE);
            Ok(ArtifactVersions { versions, has_more })
        }).await
    }

    pub(crate) async fn artifact_content(
        &self,
        p: Principal,
        artifact: String,
        version: u32,
    ) -> CoreResult<Vec<u8>> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            authorize(&tx, &p, Action::ViewSessions)?;
            visible_artifact(&tx, &p, &artifact)?;
            tx.query_row(
                "SELECT content FROM team_artifact_versions WHERE artifact_id=?1 AND version=?2",
                params![artifact, version],
                |r| r.get(0),
            )
            .optional()
            .map_err(storage)?
            .ok_or_else(|| CoreError::NotFound("产物版本".into()))
        })
        .await
    }

    /// A missing result signals a duplicate file or an outdated base version. Neither changes
    /// the catalog. Authorization, version allocation, snapshot bytes and notification are atomic.
    pub(crate) async fn publish_artifact(
        &self,
        p: Principal,
        source: PublishArtifact,
        base: Option<(String, u32)>,
        media_type: &'static str,
        bytes: Vec<u8>,
    ) -> CoreResult<Option<ArtifactSummary>> {
        if bytes.len() > MAX_ARTIFACT_BYTES as usize {
            return Err(CoreError::InvalidInput("产物超过 1 MiB".into()));
        }
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let private: bool = tx.query_row(&format!("SELECT COALESCE(sa.private, 0)
                FROM sessions LEFT JOIN session_access sa ON sa.session_id=sessions.id
                WHERE sessions.space_id=?1 AND {VISIBLE} AND sessions.id=?3"),
                params![p.space_id.as_str(), p.member_id.as_str(), source.session_id.as_str()], |r| r.get(0))
                .optional().map_err(storage)?.ok_or_else(|| CoreError::NotFound("来源会话".into()))?;
            require_scoped_actor_in(&tx, &source.session_id, Some(&p.member_id), Action::PromptSession)?;
            let (artifact, version) = match base {
                Some((artifact, previous)) => {
                    let version = previous.checked_add(1).ok_or_else(|| CoreError::LimitExceeded("版本号已满".into()))?;
                    let changed = tx.execute("UPDATE team_artifacts SET current_version=?1
                        WHERE id=?2 AND current_version=?3 AND session_id=?4 AND source_path=?5",
                        params![version, artifact, previous, source.session_id.as_str(), source.path]).map_err(storage)?;
                    if changed == 0 { return Ok(None); }
                    (artifact, version)
                }
                None => {
                    let artifact = id();
                    let title = source.title.as_deref().unwrap_or(&source.path);
                    let inserted = tx.execute("INSERT INTO team_artifacts(id,session_id,source_path,title,current_version)
                        VALUES(?1,?2,?3,?4,1) ON CONFLICT(session_id,source_path) DO NOTHING",
                        params![artifact, source.session_id.as_str(), source.path, title]).map_err(storage)?;
                    if inserted == 0 { return Ok(None); }
                    (artifact, 1)
                }
            };
            let actor = get_member_in(&tx, &p.member_id)?;
            tx.execute("INSERT INTO team_artifact_versions
                (artifact_id,version,published_by,author_name,created_at,notes,labels,size,media_type,content)
                VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
                params![artifact, version, actor.id.as_str(), actor.display_name, now_ms(),
                    source.notes, to_json(&source.labels).map_err(storage)?, bytes.len() as i64, media_type, bytes])
                .map_err(storage)?;
            let result = visible_artifact(&tx, &p, &artifact)?;
            bump(&tx, &p.space_id, if private { p.member_id.as_str() } else { "*" })?;
            tx.commit().map_err(storage)?;
            Ok(Some(result))
        }).await
    }
}
