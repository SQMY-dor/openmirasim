//! Team admission. A request occupies a member seat only when its owner claims it.

use super::members::{authorize_in, get_member_in, insert_member, insert_token};
use super::{Authorize, Db, audit, enum_str, parse_enum, storage};
use crate::auth::{generate_secret, hash_secret};
use om_core::auth::{Action, IssuedToken, MAX_MEMBERS_PER_SPACE, Principal, Role, TOKEN_PREFIX};
use om_core::ids::{MemberId, SpaceId, TokenId};
use om_core::team_invites::{
    ClaimTeamJoin, CreateTeamInvite, IssuedTeamInvite, SubmitTeamJoin, TeamInvite, TeamInvites,
    TeamJoinClaim, TeamJoinReceipt, TeamJoinRequest, TeamJoinStatus,
};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Params, Row, TransactionBehavior, params};
use uuid::Uuid;

const INVITE_PREFIX: &str = "omi_";
const CLAIM_PREFIX: &str = "omj_";
const DEFAULT_HOURS: u32 = 7 * 24;
const MAX_HOURS: u32 = 30 * 24;
// The invitation remains usable by other applicants while a moderator reviews requests.
// Bound the amount of persistent data a holder of a shared code can create.
const MAX_REQUESTS_PER_INVITE: u32 = 120;

const INVITES: &str = "SELECT i.id, i.role, i.requires_approval, i.max_uses, i.uses, i.created_by,
            i.created_at, i.expires_at, i.revoked_at, i.space_id, i.created_with
     FROM team_invites i";
const REQUESTS: &str = "SELECT j.id, j.invite_id, j.display_name, i.role, j.status, j.created_at,
            j.decided_by, j.decided_with
     FROM team_join_requests j JOIN team_invites i ON i.id = j.invite_id";

struct StoredInvite {
    invite: TeamInvite,
    space: SpaceId,
    created_with: TokenId,
}

fn invite_row(row: &Row<'_>) -> rusqlite::Result<StoredInvite> {
    Ok(StoredInvite {
        invite: TeamInvite {
            id: row.get(0)?,
            role: parse_enum(1, &row.get::<_, String>(1)?)?,
            requires_approval: row.get(2)?,
            max_uses: row.get(3)?,
            uses: row.get(4)?,
            created_by: MemberId(row.get(5)?),
            created_at: row.get(6)?,
            expires_at: row.get(7)?,
            revoked_at: row.get(8)?,
        },
        space: SpaceId(row.get(9)?),
        created_with: TokenId(row.get(10)?),
    })
}

struct StoredRequest {
    request: TeamJoinRequest,
    decided_by: Option<MemberId>,
    decided_with: Option<TokenId>,
}

fn request_row(row: &Row<'_>) -> rusqlite::Result<StoredRequest> {
    Ok(StoredRequest {
        request: TeamJoinRequest {
            id: row.get(0)?,
            invite_id: row.get(1)?,
            display_name: row.get(2)?,
            role: parse_enum(3, &row.get::<_, String>(3)?)?,
            status: parse_enum(4, &row.get::<_, String>(4)?)?,
            created_at: row.get(5)?,
        },
        decided_by: row.get::<_, Option<String>>(6)?.map(MemberId),
        decided_with: row.get::<_, Option<String>>(7)?.map(TokenId),
    })
}

// Predicates at all call sites are SQL literals. All caller input is bound separately.
fn find_invite(conn: &Connection, predicate: &str, args: impl Params) -> CoreResult<StoredInvite> {
    conn.query_row(&format!("{INVITES} WHERE {predicate}"), args, invite_row)
        .optional()
        .map_err(storage)?
        .ok_or_else(unavailable)
}

fn find_request(
    conn: &Connection,
    predicate: &str,
    args: impl Params,
) -> CoreResult<Option<StoredRequest>> {
    conn.query_row(&format!("{REQUESTS} WHERE {predicate}"), args, request_row)
        .optional()
        .map_err(storage)
}

fn secret_shape(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn unavailable() -> CoreError {
    CoreError::NotFound("invitation or join request unavailable".into())
}

fn manager_grant(
    conn: &Connection,
    space: &SpaceId,
    member: &MemberId,
    token: &TokenId,
    role: Option<Role>,
) -> CoreResult<Option<i64>> {
    let check = Authorize::with_token(member.clone(), token.clone(), move |actor, _| {
        if actor.role.can(Action::ManageMembers) && role.is_none_or(|r| actor.role.can_assign(r)) {
            Ok(())
        } else {
            Err(CoreError::Forbidden("cannot manage this invitation".into()))
        }
    });
    authorize_in(conn, Some(check), space, None)
}

// Public callers never learn the reason a sponsor, invitation or approval stopped working.
fn public_grant(result: CoreResult<Option<i64>>) -> CoreResult<Option<i64>> {
    result.map_err(|err| match err {
        CoreError::Forbidden(_) | CoreError::Unauthenticated(_) | CoreError::NotFound(_) => {
            unavailable()
        }
        other => other,
    })
}

fn active_invite_grant(conn: &Connection, stored: &StoredInvite) -> CoreResult<Option<i64>> {
    let i = &stored.invite;
    if i.revoked_at.is_some() || i.expires_at <= now_ms() || i.uses >= i.max_uses {
        return Err(unavailable());
    }
    public_grant(manager_grant(
        conn,
        &stored.space,
        &i.created_by,
        &stored.created_with,
        Some(i.role),
    ))
}

impl Db {
    pub(crate) async fn team_invites(&self, p: Principal) -> CoreResult<TeamInvites> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            manager_grant(&tx, &p.space_id, &p.member_id, &p.token_id, None)?;
            let role = get_member_in(&tx, &p.member_id)?.role;
            let mut query = tx
                .prepare(&format!(
                    "{INVITES} WHERE i.space_id = ?1 ORDER BY i.created_at DESC, i.id DESC"
                ))
                .map_err(storage)?;
            let mut invites = Vec::new();
            for row in query
                .query_map([p.space_id.as_str()], invite_row)
                .map_err(storage)?
            {
                let invite = row.map_err(storage)?.invite;
                if role.can_assign(invite.role) {
                    invites.push(invite);
                }
            }
            let mut query = tx
                .prepare(&format!(
                    "{REQUESTS} WHERE i.space_id = ?1 AND j.status = 'pending'
                 AND i.revoked_at IS NULL AND i.expires_at > ?2 AND i.uses < i.max_uses
                 ORDER BY j.created_at, j.id"
                ))
                .map_err(storage)?;
            let mut requests = Vec::new();
            for row in query
                .query_map(params![p.space_id.as_str(), now_ms()], request_row)
                .map_err(storage)?
            {
                let request = row.map_err(storage)?.request;
                if role.can_assign(request.role) {
                    requests.push(request);
                }
            }
            Ok(TeamInvites { invites, requests })
        })
        .await
    }

    pub(crate) async fn create_team_invite(
        &self,
        p: Principal,
        create: CreateTeamInvite,
    ) -> CoreResult<IssuedTeamInvite> {
        let hours = create.expires_in_hours.unwrap_or(DEFAULT_HOURS);
        let max_uses = create.max_uses.unwrap_or(1);
        if !(1..=MAX_HOURS).contains(&hours)
            || !(1..=MAX_MEMBERS_PER_SPACE as u32).contains(&max_uses)
        {
            return Err(CoreError::InvalidInput(format!(
                "expiry must be 1 to {MAX_HOURS} hours and uses must be 1 to {MAX_MEMBERS_PER_SPACE}"
            )));
        }
        let mut code = generate_secret()?;
        code.replace_range(..TOKEN_PREFIX.len(), INVITE_PREFIX);
        let code_hash = hash_secret(&code);
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let ceiling = manager_grant(&tx, &p.space_id, &p.member_id, &p.token_id, Some(create.role))?;
            let created_at = now_ms();
            let requested_expiry = created_at + i64::from(hours) * 3_600_000;
            let invite = TeamInvite {
                id: Uuid::now_v7().to_string(),
                role: create.role,
                requires_approval: create.requires_approval,
                max_uses,
                uses: 0,
                created_by: p.member_id.clone(),
                created_at,
                expires_at: ceiling.map_or(requested_expiry, |t| t.min(requested_expiry)),
                revoked_at: None,
            };
            tx.execute(
                "INSERT INTO team_invites
                 (id, space_id, code_hash, role, requires_approval, max_uses, created_by,
                  created_with, created_at, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![invite.id, p.space_id.as_str(), code_hash, enum_str(&invite.role),
                    invite.requires_approval, max_uses, p.member_id.as_str(), p.token_id.as_str(),
                    created_at, invite.expires_at],
            ).map_err(storage)?;
            audit::insert(&tx, Some(&p.member_id), "team_invite.created", &invite.id,
                &serde_json::json!({"role": invite.role, "requires_approval": invite.requires_approval,
                                   "max_uses": max_uses, "expires_at": invite.expires_at}))?;
            tx.commit().map_err(storage)?;
            Ok(IssuedTeamInvite { invite, code })
        }).await
    }

    pub(crate) async fn revoke_team_invite(&self, p: Principal, id: String) -> CoreResult<()> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let stored = find_invite(
                &tx,
                "i.id = ?1 AND i.space_id = ?2",
                params![id, p.space_id.as_str()],
            )?;
            manager_grant(
                &tx,
                &p.space_id,
                &p.member_id,
                &p.token_id,
                Some(stored.invite.role),
            )?;
            if stored.invite.revoked_at.is_none() {
                tx.execute(
                    "UPDATE team_invites SET revoked_at = ?2 WHERE id = ?1",
                    params![id, now_ms()],
                )
                .map_err(storage)?;
                audit::insert(
                    &tx,
                    Some(&p.member_id),
                    "team_invite.revoked",
                    &id,
                    &serde_json::json!({}),
                )?;
            }
            tx.commit().map_err(storage)
        })
        .await
    }

    pub(crate) async fn submit_team_join(
        &self,
        submission: SubmitTeamJoin,
    ) -> CoreResult<TeamJoinReceipt> {
        if !secret_shape(&submission.code, INVITE_PREFIX)
            || !secret_shape(&submission.claim_secret, CLAIM_PREFIX)
        {
            return Err(unavailable());
        }
        let name = submission.display_name.trim().to_owned();
        if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput(
                "display name must be 1 to 64 printable characters".into(),
            ));
        }
        let code_hash = hash_secret(&submission.code);
        let claim_hash = hash_secret(&submission.claim_secret);
        // Unknown codes never take the writer lock.
        let invite_id = self
            .read(move |conn| {
                find_invite(conn, "i.code_hash = ?1", [code_hash]).map(|s| s.invite.id)
            })
            .await?;
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let stored = find_invite(&tx, "i.id = ?1", [&invite_id])?;
            if let Some(existing) = find_request(&tx, "j.claim_hash = ?1", [&claim_hash])? {
                let request = existing.request;
                if request.invite_id != invite_id || request.display_name != name {
                    return Err(unavailable());
                }
                if matches!(request.status, TeamJoinStatus::Pending | TeamJoinStatus::Approved) {
                    active_invite_grant(&tx, &stored)?;
                }
                return Ok(TeamJoinReceipt { id: request.id, status: request.status });
            }
            active_invite_grant(&tx, &stored)?;
            let count: u32 = tx.query_row(
                "SELECT count(*) FROM team_join_requests WHERE invite_id = ?1", [&invite_id], |r| r.get(0),
            ).map_err(storage)?;
            if count >= MAX_REQUESTS_PER_INVITE {
                return Err(CoreError::LimitExceeded("this invitation has reached its request limit".into()));
            }
            let id = Uuid::now_v7().to_string();
            let status = if stored.invite.requires_approval { TeamJoinStatus::Pending } else { TeamJoinStatus::Approved };
            tx.execute(
                "INSERT INTO team_join_requests (id, invite_id, claim_hash, display_name, status, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, invite_id, claim_hash, name, enum_str(&status), now_ms()],
            ).map_err(storage)?;
            tx.commit().map_err(storage)?;
            Ok(TeamJoinReceipt { id, status })
        }).await
    }

    pub(crate) async fn decide_team_join(
        &self,
        p: Principal,
        id: String,
        approve: bool,
    ) -> CoreResult<TeamJoinRequest> {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let mut request = find_request(&tx, "j.id = ?1 AND i.space_id = ?2", params![id, p.space_id.as_str()])?
                .ok_or_else(unavailable)?.request;
            manager_grant(&tx, &p.space_id, &p.member_id, &p.token_id, Some(request.role))?;
            let status = if approve { TeamJoinStatus::Approved } else { TeamJoinStatus::Denied };
            if request.status == status || (request.status == TeamJoinStatus::Claimed && approve) {
                return Ok(request);
            }
            if request.status != TeamJoinStatus::Pending {
                return Err(CoreError::ApprovalAlreadyResolved(id));
            }
            if approve {
                let invite = find_invite(&tx, "i.id = ?1", [&request.invite_id])?;
                active_invite_grant(&tx, &invite)?;
            }
            tx.execute(
                "UPDATE team_join_requests SET status = ?2, decided_by = ?3, decided_with = ?4 WHERE id = ?1",
                params![id, enum_str(&status), p.member_id.as_str(), p.token_id.as_str()],
            ).map_err(storage)?;
            request.status = status;
            audit::insert(&tx, Some(&p.member_id), "team_join.decided", &id,
                &serde_json::json!({"status": status, "invite_id": request.invite_id}))?;
            tx.commit().map_err(storage)?;
            Ok(request)
        }).await
    }

    pub(crate) async fn claim_team_join(&self, claim: ClaimTeamJoin) -> CoreResult<TeamJoinClaim> {
        if !secret_shape(&claim.claim_secret, CLAIM_PREFIX) {
            return Err(unavailable());
        }
        if claim
            .device_secret
            .as_ref()
            .is_some_and(|s| !secret_shape(s, TOKEN_PREFIX))
        {
            return Err(CoreError::InvalidInput(
                "invalid device secret format".into(),
            ));
        }
        let claim_hash = hash_secret(&claim.claim_secret);
        let lookup_hash = claim_hash.clone();
        // Unknown secrets and polling by waiting applicants only use read connections.
        let current = self
            .read(move |conn| {
                let tx = conn.unchecked_transaction().map_err(storage)?;
                let stored = find_request(&tx, "j.claim_hash = ?1", [lookup_hash])?
                    .ok_or_else(unavailable)?;
                claim_status(&tx, &stored)
            })
            .await?;
        if let Some(current) = current {
            return Ok(current);
        }
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let stored =
                find_request(&tx, "j.claim_hash = ?1", [claim_hash])?.ok_or_else(unavailable)?;
            let request = &stored.request;
            if let Some(current) = claim_status(&tx, &stored)? {
                return Ok(current);
            }
            let invite = find_invite(&tx, "i.id = ?1", [&request.invite_id])?;
            let sponsor_expiry = active_invite_grant(&tx, &invite)?;
            let moderator_expiry = match (stored.decided_by, stored.decided_with) {
                (Some(ref member), Some(ref token)) => public_grant(manager_grant(
                    &tx,
                    &invite.space,
                    member,
                    token,
                    Some(request.role),
                ))?,
                (None, None) if !invite.invite.requires_approval => None,
                _ => return Err(unavailable()),
            };
            let expires_at = sponsor_expiry.into_iter().chain(moderator_expiry).min();
            let secret = match claim.device_secret {
                Some(s) => s,
                None => generate_secret()?,
            };
            let member = insert_member(&tx, &invite.space, &request.display_name, request.role)?;
            let token = insert_token(
                &tx,
                &member,
                &hash_secret(&secret),
                "Team invitation",
                expires_at,
            )?;
            tx.execute(
                "UPDATE team_join_requests SET status = 'claimed' WHERE id = ?1",
                [&request.id],
            )
            .map_err(storage)?;
            tx.execute(
                "UPDATE team_invites SET uses = uses + 1 WHERE id = ?1",
                [&request.invite_id],
            )
            .map_err(storage)?;
            audit::insert(
                &tx,
                None,
                "member.joined",
                member.id.as_str(),
                &serde_json::json!({"invite_id": request.invite_id, "request_id": request.id,
                                   "role": request.role, "token_id": token.id}),
            )?;
            tx.commit().map_err(storage)?;
            Ok(TeamJoinClaim::Joined {
                issued: IssuedToken { token, secret },
            })
        })
        .await
    }
}

fn claim_status(conn: &Connection, stored: &StoredRequest) -> CoreResult<Option<TeamJoinClaim>> {
    match stored.request.status {
        TeamJoinStatus::Claimed => Ok(Some(TeamJoinClaim::Claimed)),
        TeamJoinStatus::Denied => Ok(Some(TeamJoinClaim::Denied)),
        TeamJoinStatus::Pending => {
            let invite = find_invite(conn, "i.id = ?1", [&stored.request.invite_id])?;
            active_invite_grant(conn, &invite)?;
            Ok(Some(TeamJoinClaim::Pending))
        }
        TeamJoinStatus::Approved => Ok(None),
    }
}
