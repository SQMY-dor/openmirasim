//! Guest grants never create a member or a device token.

use super::members::authorize_in;
use super::team::{active_assistant, bounded_text};
use super::{Authorize, Db, audit, storage};
use crate::auth::{generate_secret, hash_secret};
use om_core::agent_shares::{AGENT_SHARE_PREFIX, AgentShare, CreateAgentShare, IssuedAgentShare};
use om_core::auth::{Action, Principal, TOKEN_PREFIX};
use om_core::ids::{MemberId, SessionId, SpaceId, TokenId};
use om_core::sandbox::SandboxMode;
use om_core::session::SessionConfig;
use om_core::session_sharing::ScopedSessionAccess;
use om_core::team::TeamAssistant;
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use uuid::Uuid;

const COLUMNS: &str = "id, name, assistant_id, created_by, created_at, expires_at,
                       max_sessions, sessions_used, revoked_at";

fn share_row(row: &Row<'_>) -> rusqlite::Result<AgentShare> {
    Ok(AgentShare {
        id: row.get(0)?,
        name: row.get(1)?,
        assistant_id: row.get(2)?,
        created_by: MemberId(row.get(3)?),
        created_at: row.get(4)?,
        expires_at: row.get(5)?,
        max_sessions: row.get(6)?,
        sessions_used: row.get(7)?,
        revoked_at: row.get(8)?,
    })
}

fn unavailable() -> CoreError {
    CoreError::Unauthenticated("agent share unavailable".into())
}

fn manager(
    conn: &Connection,
    space: &SpaceId,
    member: &MemberId,
    device: &TokenId,
) -> CoreResult<Option<i64>> {
    let guard = Authorize::with_token(member.clone(), device.clone(), |actor, _| {
        if actor.role.can(Action::ManageWorkspaces) {
            Ok(())
        } else {
            Err(CoreError::Forbidden(
                "managing agent shares requires an administrator".into(),
            ))
        }
    });
    authorize_in(conn, Some(guard), space, None)
}

// A later edit to the assistant must not delegate new workspace or tool access
// to a client holding an old grant. Cosmetic changes leave existing grants usable.
fn profile_hash(assistant: &TeamAssistant) -> CoreResult<String> {
    let execution = serde_json::to_string(&(
        &assistant.harness_id,
        &assistant.model,
        &assistant.workspace_id,
        &assistant.instructions,
    ))
    .map_err(storage)?;
    Ok(hash_secret(&execution))
}

pub(crate) struct AgentShareGrant {
    pub(crate) share: AgentShare,
    pub(crate) space: SpaceId,
    pub(crate) assistant: TeamAssistant,
}

impl AgentShareGrant {
    pub(crate) fn require_capacity(&self) -> CoreResult<()> {
        if self.share.sessions_used >= self.share.max_sessions {
            return Err(CoreError::LimitExceeded(
                "agent share session limit reached".into(),
            ));
        }
        Ok(())
    }
}

enum Lookup<'a> {
    SecretHash(&'a str),
    ShareId(&'a str),
}

fn live_grant(conn: &Connection, lookup: Lookup<'_>) -> CoreResult<AgentShareGrant> {
    let (column, value) = match lookup {
        Lookup::SecretHash(hash) => ("secret_hash", hash),
        Lookup::ShareId(id) => ("id", id),
    };
    let (share, space, device, approved_hash) = conn
        .query_row(
            &format!(
                "SELECT {COLUMNS}, space_id, created_with, profile_hash FROM agent_shares
                  WHERE {column} = ?1 AND revoked_at IS NULL AND expires_at > ?2"
            ),
            params![value, now_ms()],
            |r| {
                Ok((
                    share_row(r)?,
                    SpaceId(r.get(9)?),
                    TokenId(r.get(10)?),
                    r.get::<_, String>(11)?,
                ))
            },
        )
        .optional()
        .map_err(storage)?
        .ok_or_else(unavailable)?;
    // Both the sponsor and the credential used to delegate must still be active.
    let public_error = |err| match err {
        CoreError::Forbidden(_) | CoreError::Unauthenticated(_) | CoreError::NotFound(_) => {
            unavailable()
        }
        other => other,
    };
    manager(conn, &space, &share.created_by, &device).map_err(public_error)?;
    let assistant = active_assistant(conn, &space, &share.assistant_id).map_err(public_error)?;
    if profile_hash(&assistant)? != approved_hash {
        return Err(unavailable());
    }
    Ok(AgentShareGrant {
        share,
        space,
        assistant,
    })
}

/// Called inside the same transaction that inserts the private session and its owner policy.
/// A crash or concurrent creator cannot produce a guest binding without consuming its slot.
pub(super) fn bind_session(
    conn: &Connection,
    share_id: &str,
    session: &SessionId,
    space: &SpaceId,
    owner: Option<&MemberId>,
    access: Option<ScopedSessionAccess>,
    config: &SessionConfig,
) -> CoreResult<()> {
    let grant = live_grant(conn, Lookup::ShareId(share_id))?;
    grant.require_capacity()?;
    if space != &grant.space
        || owner != Some(&grant.share.created_by)
        || access
            != Some(ScopedSessionAccess {
                private: true,
                shared: false,
                requester_approvals_only: true,
            })
        || config.sandbox != SandboxMode::Bwrap
        || config.harness_id != grant.assistant.harness_id
        || config.model != grant.assistant.model
        || config.workspace_id != grant.assistant.workspace_id
    {
        return Err(unavailable());
    }
    conn.execute(
        "INSERT INTO agent_share_sessions(session_id, share_id) VALUES (?1, ?2)",
        params![session.as_str(), share_id],
    )
    .map_err(storage)?;
    conn.execute(
        "UPDATE agent_shares SET sessions_used = sessions_used + 1 WHERE id = ?1",
        [share_id],
    )
    .map_err(storage)?;
    audit::insert(
        conn,
        owner,
        "agent_share.session_created",
        session.as_str(),
        &serde_json::json!({"share_id": share_id}),
    )
}

impl Db {
    pub(crate) async fn agent_shares(&self, p: Principal) -> CoreResult<Vec<AgentShare>> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            manager(&tx, &p.space_id, &p.member_id, &p.token_id)?;
            let mut stmt = tx
                .prepare(&format!(
                    "SELECT {COLUMNS} FROM agent_shares
                WHERE space_id = ?1 ORDER BY created_at DESC, id DESC"
                ))
                .map_err(storage)?;
            stmt.query_map([p.space_id.as_str()], share_row)
                .map_err(storage)?
                .collect::<Result<_, _>>()
                .map_err(storage)
        })
        .await
    }

    pub(crate) async fn agent_share_profile(
        &self,
        p: &Principal,
        id: &str,
    ) -> CoreResult<TeamAssistant> {
        let (p, id) = (p.clone(), id.to_owned());
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            manager(&tx, &p.space_id, &p.member_id, &p.token_id)?;
            active_assistant(&tx, &p.space_id, &id)
        })
        .await
    }

    pub(crate) async fn issue_agent_share(
        &self,
        p: Principal,
        request: CreateAgentShare,
        approved: TeamAssistant,
    ) -> CoreResult<IssuedAgentShare> {
        let name = bounded_text("share name", &request.name, 72)?;
        let max_sessions = request.max_sessions.unwrap_or(4);
        let hours = request.expires_in_hours.unwrap_or(24);
        if name.chars().any(char::is_control)
            || !(1..=16).contains(&max_sessions)
            || !(1..=168).contains(&hours)
        {
            return Err(CoreError::InvalidInput(
                "use a single-line name, 1 to 16 sessions, and 1 to 168 hours".into(),
            ));
        }
        let mut secret = generate_secret()?;
        secret.replace_range(..TOKEN_PREFIX.len(), AGENT_SHARE_PREFIX);
        let secret_hash = hash_secret(&secret);
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let ceiling = manager(&tx, &p.space_id, &p.member_id, &p.token_id)?;
            let assistant = active_assistant(&tx, &p.space_id, &request.assistant_id)?;
            let approved_hash = profile_hash(&approved)?;
            if approved.id != assistant.id || approved_hash != profile_hash(&assistant)? {
                return Err(CoreError::InvalidInput("assistant configuration changed; retry creation".into()));
            }
            let created_at = now_ms();
            let expiry = created_at + i64::from(hours) * 3_600_000;
            let share = AgentShare {
                id: Uuid::now_v7().to_string(), name, assistant_id: request.assistant_id,
                created_by: p.member_id.clone(), created_at, expires_at: ceiling.map_or(expiry, |t| t.min(expiry)),
                max_sessions, sessions_used: 0, revoked_at: None,
            };
            tx.execute("INSERT INTO agent_shares(id, space_id, name, assistant_id, profile_hash, secret_hash,
                    created_by, created_with, created_at, expires_at, max_sessions)
                VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)",
                params![share.id, p.space_id.as_str(), share.name, share.assistant_id, approved_hash, secret_hash,
                    p.member_id.as_str(), p.token_id.as_str(), created_at, share.expires_at, max_sessions]).map_err(storage)?;
            audit::insert(&tx, Some(&p.member_id), "agent_share.created", &share.id,
                &serde_json::json!({"assistant_id": share.assistant_id, "max_sessions": max_sessions, "expires_at": share.expires_at}))?;
            tx.commit().map_err(storage)?;
            Ok(IssuedAgentShare { share, secret })
        }).await
    }

    pub(crate) async fn revoke_agent_share(
        &self,
        p: Principal,
        id: String,
    ) -> CoreResult<Vec<SessionId>> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            manager(&tx, &p.space_id, &p.member_id, &p.token_id)?;
            let revoked: Option<i64> = tx
                .query_row(
                    "SELECT revoked_at FROM agent_shares WHERE id=?1 AND space_id=?2",
                    params![id, p.space_id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage)?
                .ok_or_else(|| CoreError::NotFound("agent share".into()))?;
            if revoked.is_none() {
                tx.execute(
                    "UPDATE agent_shares SET revoked_at=?2 WHERE id=?1",
                    params![id, now_ms()],
                )
                .map_err(storage)?;
                audit::insert(
                    &tx,
                    Some(&p.member_id),
                    "agent_share.revoked",
                    &id,
                    &serde_json::json!({}),
                )?;
            }
            let sessions = {
                let mut stmt = tx
                    .prepare("SELECT session_id FROM agent_share_sessions WHERE share_id=?1")
                    .map_err(storage)?;
                stmt.query_map([&id], |r| Ok(SessionId(r.get(0)?)))
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?
            };
            tx.commit().map_err(storage)?;
            Ok(sessions)
        })
        .await
    }

    pub(crate) async fn agent_share_grant(
        &self,
        secret: &str,
        session: Option<&SessionId>,
    ) -> CoreResult<AgentShareGrant> {
        if !secret
            .strip_prefix(AGENT_SHARE_PREFIX)
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(unavailable());
        }
        let hash = hash_secret(secret);
        let session = session.cloned();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let grant = live_grant(&tx, Lookup::SecretHash(&hash))?;
            if let Some(session) = session {
                let bound: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM agent_share_sessions
                    WHERE share_id=?1 AND session_id=?2)",
                        params![grant.share.id, session.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(storage)?;
                if !bound {
                    return Err(CoreError::NotFound("shared session".into()));
                }
            }
            Ok(grant)
        })
        .await
    }

    /// Release a committed slot if attaching the workspace or initializing the sandbox
    /// failed before a guest session was returned. The diagnostic session stays private.
    pub(crate) async fn release_agent_share_slot(&self, session: &SessionId) -> CoreResult<()> {
        let id = session.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let share: Option<String> = tx
                .query_row(
                    "DELETE FROM agent_share_sessions WHERE session_id=?1 RETURNING share_id",
                    [id.as_str()],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage)?;
            if let Some(share) = share {
                tx.execute(
                    "UPDATE agent_shares SET sessions_used=sessions_used-1 WHERE id=?1",
                    [share],
                )
                .map_err(storage)?;
            }
            tx.commit().map_err(storage)
        })
        .await
    }
}
