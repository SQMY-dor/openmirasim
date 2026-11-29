//! Session visibility is immutable. Control is evaluated against current space
//! membership and the stored sharing policy whenever a member acts.

use super::members::{authorize_in, get_member_in};
use super::{Authorize, Db, SESSION_COLUMNS, audit, row_to_session, storage};
use om_core::auth::{Action, MemberRecord, Principal};
use om_core::ids::{MemberId, SessionId, SpaceId};
use om_core::session::SessionSummary;
use om_core::session_sharing::{ScopedSessionAccess, SessionAccess, SessionControlRequest};
use om_core::{CoreError, CoreResult};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

pub(super) const VISIBLE: &str = "NOT EXISTS (SELECT 1 FROM session_access a
    WHERE a.session_id = sessions.id AND a.private = 1 AND a.owner_id <> ?2)";

// Both the single-session check and the inbox use these predicates with the
// current member at ?2 and session_access LEFT JOINed as a. Legacy sessions
// have no access row and retain their space-wide control policy.
pub(super) const CONTROL: &str = "(a.session_id IS NULL OR a.owner_id = ?2 OR a.shared = 1
    OR (a.private = 0 AND a.requester_approvals_only = 0 AND EXISTS (
        SELECT 1 FROM session_control_requests g WHERE g.session_id = a.session_id
        AND g.member_id = ?2 AND g.granted = 1)))";
pub(super) const APPROVER: &str =
    "(a.session_id IS NULL OR a.owner_id = ?2 OR a.requester_approvals_only = 0)";

fn missing(id: &SessionId) -> CoreError {
    CoreError::NotFound(format!("session {id}"))
}

struct Policy {
    space: SpaceId,
    owner: Option<MemberId>,
    settings: ScopedSessionAccess,
}

fn policy_in(conn: &Connection, id: &SessionId) -> CoreResult<Policy> {
    conn.query_row(
        "SELECT s.space_id, a.owner_id, COALESCE(a.private, 0), COALESCE(a.shared, 1),
                COALESCE(a.requester_approvals_only, 0)
         FROM sessions s LEFT JOIN session_access a ON a.session_id = s.id WHERE s.id = ?1",
        [id.as_str()],
        |r| {
            Ok(Policy {
                space: SpaceId(r.get(0)?),
                owner: r.get::<_, Option<String>>(1)?.map(MemberId),
                settings: ScopedSessionAccess {
                    private: r.get(2)?,
                    shared: r.get(3)?,
                    requester_approvals_only: r.get(4)?,
                },
            })
        },
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| missing(id))
}

fn editable(policy: &Policy) -> bool {
    policy.owner.is_some() && !policy.settings.private && !policy.settings.requester_approvals_only
}

impl Policy {
    fn access(
        &self,
        conn: &Connection,
        id: &SessionId,
        member: &MemberRecord,
    ) -> CoreResult<SessionAccess> {
        let owner = self.owner.as_ref() == Some(&member.id);
        if self.space != member.space_id || !member.is_active() || (self.settings.private && !owner)
        {
            return Err(missing(id));
        }
        let (allowed, approval_scope): (bool, bool) = conn
            .query_row(
                &format!(
                    "SELECT {CONTROL}, {APPROVER} FROM sessions
                LEFT JOIN session_access a ON a.session_id = sessions.id WHERE sessions.id = ?1"
                ),
                params![id.as_str(), member.id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(storage)?;
        Ok(SessionAccess {
            scoped: self.owner.is_some(),
            owner_id: self.owner.clone(),
            private: self.settings.private,
            shared: self.settings.shared,
            requester_approvals_only: self.settings.requester_approvals_only,
            can_control: allowed && member.role.can(Action::PromptSession),
            can_approve: allowed && approval_scope && member.role.can(Action::ResolveApproval),
            can_manage: owner && editable(self) && member.role.can(Action::PromptSession),
            requests: Vec::new(),
        })
    }
}

fn access_with_requests(
    conn: &Connection,
    id: &SessionId,
    member: &MemberRecord,
) -> CoreResult<SessionAccess> {
    let mut access = policy_in(conn, id)?.access(conn, id, member)?;
    let mut stmt = conn
        .prepare(
            "SELECT member_id, granted FROM session_control_requests WHERE session_id = ?1
         AND (?2 OR member_id = ?3) ORDER BY member_id",
        )
        .map_err(storage)?;
    access.requests = stmt
        .query_map(
            params![id.as_str(), access.can_manage, member.id.as_str()],
            |r| {
                Ok(SessionControlRequest {
                    member_id: MemberId(r.get(0)?),
                    granted: r.get(1)?,
                })
            },
        )
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)?;
    Ok(access)
}

// Internal legacy harness callers historically used anonymous or synthetic member IDs.
// Only opt-in sessions require a real, currently authorized actor at delivery.
pub(super) fn require_scoped_actor_in(
    conn: &Connection,
    id: &SessionId,
    member: Option<&MemberId>,
    action: Action,
) -> CoreResult<()> {
    let policy = policy_in(conn, id)?;
    if policy.owner.is_none() {
        return Ok(());
    }
    let member =
        member.ok_or_else(|| CoreError::Forbidden("a session controller is required".into()))?;
    let access = policy.access(conn, id, &get_member_in(conn, member)?)?;
    let allowed = match action {
        Action::ResolveApproval => access.can_approve,
        _ => access.can_control,
    };
    if !allowed {
        return Err(CoreError::Forbidden(
            "this member may not control the session".into(),
        ));
    }
    Ok(())
}

pub(super) fn insert_policy(
    conn: &Connection,
    id: &SessionId,
    space: &SpaceId,
    owner: Option<&MemberId>,
    settings: ScopedSessionAccess,
) -> CoreResult<()> {
    let owner =
        owner.ok_or_else(|| CoreError::InvalidInput("a scoped session needs an owner".into()))?;
    let actor = get_member_in(conn, owner)?;
    if !actor.is_active() || &actor.space_id != space || !actor.role.can(Action::CreateSession) {
        return Err(CoreError::Forbidden(
            "member cannot create a session in this space".into(),
        ));
    }
    if settings.shared && (settings.private || settings.requester_approvals_only) {
        return Err(CoreError::InvalidInput(
            "requester-bound sessions cannot be shared".into(),
        ));
    }
    conn.execute(
        "INSERT INTO session_access (session_id, owner_id, private, shared, requester_approvals_only)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![id.as_str(), owner.as_str(), settings.private, settings.shared, settings.requester_approvals_only],
    ).map_err(storage)?;
    Ok(())
}

pub(crate) enum AccessChange {
    Share(bool),
    Request,
    Decide(MemberId, bool),
}

impl Db {
    pub async fn list_visible_sessions(&self, p: &Principal) -> CoreResult<Vec<SessionSummary>> {
        let p = p.clone();
        self.read(move |conn| {
            let mut stmt = conn.prepare(&format!(
                "{SESSION_COLUMNS} WHERE space_id = ?1 AND {VISIBLE} ORDER BY created_at DESC, id DESC"
            )).map_err(storage)?;
            stmt.query_map(params![p.space_id.as_str(), p.member_id.as_str()], row_to_session)
                .map_err(storage)?.collect::<Result<_, _>>().map_err(storage)
        }).await
    }

    pub async fn visible_session(
        &self,
        id: &SessionId,
        p: &Principal,
    ) -> CoreResult<SessionSummary> {
        let (id, p) = (id.clone(), p.clone());
        self.read(move |conn| {
            conn.query_row(
                &format!("{SESSION_COLUMNS} WHERE space_id = ?1 AND id = ?3 AND {VISIBLE}"),
                params![p.space_id.as_str(), p.member_id.as_str(), id.as_str()],
                row_to_session,
            )
            .optional()
            .map_err(storage)?
            .ok_or_else(|| missing(&id))
        })
        .await
    }

    pub async fn session_access(&self, id: &SessionId, p: &Principal) -> CoreResult<SessionAccess> {
        let (id, p) = (id.clone(), p.clone());
        self.read(move |conn| {
            let member = get_member_in(conn, &p.member_id)?;
            if member.space_id != p.space_id {
                return Err(missing(&id));
            }
            access_with_requests(conn, &id, &member)
        })
        .await
    }

    pub(crate) async fn scoped_policy(
        &self,
        id: &SessionId,
    ) -> CoreResult<Option<(MemberId, ScopedSessionAccess)>> {
        let id = id.clone();
        self.read(move |conn| {
            let p = policy_in(conn, &id)?;
            Ok(p.owner.map(|owner| (owner, p.settings)))
        })
        .await
    }

    /// Enforce both current team role and session-specific control, including for automation.
    pub async fn require_session_control(
        &self,
        id: &SessionId,
        member: &MemberId,
    ) -> CoreResult<()> {
        if !self.can_control_session(id, member).await? {
            return Err(CoreError::Forbidden(
                "this member may not control the session".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn can_control_session(
        &self,
        id: &SessionId,
        member: &MemberId,
    ) -> CoreResult<bool> {
        let (id, member) = (id.clone(), member.clone());
        self.read(move |conn| {
            Ok(policy_in(conn, &id)?
                .access(conn, &id, &get_member_in(conn, &member)?)?
                .can_control)
        })
        .await
    }

    pub(crate) async fn require_scoped_actor(
        &self,
        id: &SessionId,
        member: Option<&MemberId>,
    ) -> CoreResult<()> {
        let (id, member) = (id.clone(), member.cloned());
        self.read(move |conn| {
            require_scoped_actor_in(conn, &id, member.as_ref(), Action::PromptSession)
        })
        .await
    }

    pub(crate) async fn change_session_access(
        &self,
        id: SessionId,
        p: Principal,
        change: AccessChange,
    ) -> CoreResult<SessionAccess> {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let policy = policy_in(&tx, &id)?;
            let auth = Authorize::with_token(p.member_id.clone(), p.token_id, |_, _| Ok(()));
            authorize_in(&tx, Some(auth), &policy.space, None)?;
            let member = get_member_in(&tx, &p.member_id)?;
            let access = policy.access(&tx, &id, &member)?;
            if !editable(&policy) || !member.role.can(Action::PromptSession) {
                return Err(CoreError::Forbidden("sharing is unavailable for this session or role".into()));
            }
            let (action, detail) = match change {
                AccessChange::Request => {
                    if !access.can_control {
                        tx.execute("INSERT INTO session_control_requests (session_id, member_id)
                            VALUES (?1, ?2) ON CONFLICT DO NOTHING", params![id.as_str(), member.id.as_str()])
                            .map_err(storage)?;
                    }
                    ("session.control_requested", serde_json::json!({}))
                }
                AccessChange::Share(_) | AccessChange::Decide(_, _) if !access.can_manage => {
                    return Err(CoreError::Forbidden("only the session owner can manage control".into()));
                }
                AccessChange::Share(shared) => {
                    tx.execute("UPDATE session_access SET shared = ?2 WHERE session_id = ?1",
                        params![id.as_str(), shared]).map_err(storage)?;
                    ("session.sharing_updated", serde_json::json!({ "shared": shared }))
                }
                AccessChange::Decide(target, granted) => {
                    if granted {
                        let applicant = get_member_in(&tx, &target)?;
                        if !applicant.is_active() || applicant.space_id != policy.space || !applicant.role.can(Action::PromptSession) {
                            return Err(CoreError::Forbidden("this member cannot control a session".into()));
                        }
                        if tx.execute("UPDATE session_control_requests SET granted = 1 WHERE session_id = ?1 AND member_id = ?2",
                            params![id.as_str(), target.as_str()]).map_err(storage)? == 0 {
                            return Err(CoreError::NotFound("control request".into()));
                        }
                    } else {
                        tx.execute("DELETE FROM session_control_requests WHERE session_id = ?1 AND member_id = ?2",
                            params![id.as_str(), target.as_str()]).map_err(storage)?;
                    }
                    ("session.control_decided", serde_json::json!({ "member_id": target, "granted": granted }))
                }
            };
            audit::insert(&tx, Some(&member.id), action, id.as_str(), &detail)?;
            let result = access_with_requests(&tx, &id, &member)?;
            tx.commit().map_err(storage)?;
            Ok(result)
        }).await
    }
}
