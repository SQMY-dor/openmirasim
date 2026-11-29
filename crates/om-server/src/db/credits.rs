//! Transactions for the shared model credit pool.

use super::members::{authorize_in, get_member_in};
use super::{Authorize, Db, audit, enum_str, from_json, parse_enum, storage};
use om_core::auth::{Action, Principal};
use om_core::credits::{
    AddCreditBatch, CreditBatchReceipt, CreditCall, CreditCallState, CreditPool, MAX_CREDIT_UNITS,
    MemberCredits, ModelTokenUsage,
};
use om_core::ids::{MemberId, SessionId, SpaceId, TurnId};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};

pub(crate) struct CreditReservation {
    pub id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub member_id: MemberId,
    pub provider: String,
    pub model: String,
    pub units: i64,
}

pub(crate) enum CreditSettlement {
    Measured { units: i64, usage: ModelTokenUsage },
    Rejected,
    Unverified,
}

fn member_credits(conn: &Connection, member_id: MemberId) -> CoreResult<MemberCredits> {
    let (committed, cap) = conn
        .query_row(
            "SELECT committed, cap FROM model_credit_members WHERE member_id = ?1",
            [member_id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(storage)?
        .unwrap_or_default();
    Ok(MemberCredits {
        member_id,
        committed,
        cap,
    })
}

fn debt(conn: &Connection, space: &SpaceId) -> CoreResult<i64> {
    Ok(conn
        .query_row(
            "SELECT units FROM model_credit_debt WHERE space_id = ?1",
            [space.as_str()],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?
        .unwrap_or(0))
}

fn write_debt(tx: &Transaction<'_>, space: &SpaceId, units: i64) -> CoreResult<()> {
    tx.execute(
        "INSERT INTO model_credit_debt (space_id, units) VALUES (?1, ?2)
         ON CONFLICT (space_id) DO UPDATE SET units = excluded.units",
        params![space.as_str(), units],
    )
    .map_err(storage)?;
    Ok(())
}

fn add_units(left: i64, right: i64) -> CoreResult<i64> {
    left.checked_add(right)
        .filter(|&total| total <= MAX_CREDIT_UNITS)
        .ok_or_else(|| {
            CoreError::LimitExceeded("credit ledger amount exceeds supported range".into())
        })
}

/// Debits unexpired batches in expiry order and returns the amount they could not cover.
fn take_batches(
    tx: &Transaction<'_>,
    space: &SpaceId,
    mut units: i64,
    now: i64,
    call: Option<&str>,
) -> CoreResult<i64> {
    let mut stmt = tx
        .prepare(
            "SELECT id, remaining FROM model_credit_batches
             WHERE space_id = ?1 AND remaining > 0 AND (expires_at IS NULL OR expires_at > ?2)
             ORDER BY expires_at IS NULL, expires_at, id",
        )
        .map_err(storage)?;
    let batches: Vec<(i64, i64)> = stmt
        .query_map(params![space.as_str(), now], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)?;
    for (batch, remaining) in batches {
        if units == 0 {
            break;
        }
        let debit = remaining.min(units);
        tx.execute(
            "UPDATE model_credit_batches SET remaining = remaining - ?2 WHERE id = ?1",
            params![batch, debit],
        )
        .map_err(storage)?;
        if let Some(call) = call {
            tx.execute(
                "INSERT INTO model_credit_holds (call_id, batch_id, units) VALUES (?1, ?2, ?3)",
                params![call, batch, debit],
            )
            .map_err(storage)?;
        }
        units -= debit;
    }
    Ok(units)
}

/// Restores the unused end of a reservation to its original batches and dates.
fn return_to_batches(
    tx: &Transaction<'_>,
    space: &SpaceId,
    call: &str,
    mut units: i64,
    now: i64,
) -> CoreResult<()> {
    let mut stmt = tx
        .prepare(
            "SELECT b.id, h.units, b.expires_at FROM model_credit_holds h
             JOIN model_credit_batches b ON b.id = h.batch_id WHERE h.call_id = ?1
             ORDER BY b.expires_at IS NULL DESC, b.expires_at DESC, b.id DESC",
        )
        .map_err(storage)?;
    let holds: Vec<(i64, i64, Option<i64>)> = stmt
        .query_map([call], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)?;
    let original_debt = debt(tx, space)?;
    let mut owing = original_debt;
    for (batch, held, expires_at) in holds {
        if units == 0 {
            break;
        }
        let refund = units.min(held);
        let debt_payment = if expires_at.is_none_or(|end| now < end) {
            refund.min(owing)
        } else {
            0
        };
        owing -= debt_payment;
        units -= refund;
        tx.execute(
            "UPDATE model_credit_batches SET remaining = remaining + ?2 WHERE id = ?1",
            params![batch, refund - debt_payment],
        )
        .map_err(storage)?;
    }
    if units != 0 {
        return Err(CoreError::Storage(
            "credit reservation is missing a batch".into(),
        ));
    }
    if owing != original_debt {
        write_debt(tx, space, owing)?;
    }
    Ok(())
}

impl Db {
    pub(crate) async fn add_credit_batch(
        &self,
        principal: Principal,
        batch: AddCreditBatch,
    ) -> CoreResult<CreditBatchReceipt> {
        if batch.reference.is_empty()
            || batch.reference.len() > 128
            || !batch
                .reference
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.:".contains(&c))
        {
            return Err(CoreError::InvalidInput(
                "credit batch reference must be 1-128 characters of A-Z, a-z, 0-9, -, _, . or :"
                    .into(),
            ));
        }
        if !(1..=MAX_CREDIT_UNITS).contains(&batch.units) {
            return Err(CoreError::InvalidInput(
                "invalid credit batch amount".into(),
            ));
        }
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let space = &principal.space_id;
            let auth = Authorize::with_token(
                principal.member_id.clone(),
                principal.token_id,
                |actor, _| {
                    if actor.role.can(Action::ManageSpace) {
                        Ok(())
                    } else {
                        Err(CoreError::Forbidden(
                            "only the space owner can add credit".into(),
                        ))
                    }
                },
            );
            authorize_in(&tx, Some(auth), space, None)?;
            let prior = tx
                .query_row(
                    "SELECT amount, expires_at, created_at FROM model_credit_batches
                 WHERE space_id = ?1 AND reference = ?2",
                    params![space.as_str(), batch.reference],
                    |r| {
                        Ok(CreditBatchReceipt {
                            reference: batch.reference.clone(),
                            units: r.get(0)?,
                            expires_at: r.get(1)?,
                            created_at: r.get(2)?,
                        })
                    },
                )
                .optional()
                .map_err(storage)?;
            if let Some(prior) = prior {
                return if prior.units == batch.units && prior.expires_at == batch.expires_at {
                    Ok(prior)
                } else {
                    Err(CoreError::InvalidInput(
                        "credit batch reference already has different terms".into(),
                    ))
                };
            }
            let now = now_ms();
            if batch
                .expires_at
                .is_some_and(|end| end <= now || end > MAX_CREDIT_UNITS)
            {
                return Err(CoreError::InvalidInput(
                    "credit batch needs a valid future expiration".into(),
                ));
            }
            let contributed: i64 = tx
                .query_row(
                    "SELECT COALESCE(SUM(amount), 0) FROM model_credit_batches WHERE space_id = ?1",
                    [space.as_str()],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            add_units(contributed, batch.units)?;
            let owing = debt(&tx, space)?;
            let repayment = owing.min(batch.units);
            if repayment > 0 {
                write_debt(&tx, space, owing - repayment)?;
            }
            tx.execute(
                "INSERT INTO model_credit_batches
                    (space_id, reference, amount, remaining, expires_at, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    space.as_str(),
                    batch.reference,
                    batch.units,
                    batch.units - repayment,
                    batch.expires_at,
                    now
                ],
            )
            .map_err(storage)?;
            let receipt = CreditBatchReceipt {
                reference: batch.reference,
                units: batch.units,
                expires_at: batch.expires_at,
                created_at: now,
            };
            audit::insert(
                &tx,
                Some(&principal.member_id),
                "model_credit.add_batch",
                space.as_str(),
                &serde_json::json!({ "batch": receipt, "debt_repaid": repayment }),
            )?;
            tx.commit().map_err(storage)?;
            Ok(receipt)
        })
        .await
    }

    pub(crate) async fn set_credit_cap(
        &self,
        principal: Principal,
        member: MemberId,
        cap: Option<i64>,
    ) -> CoreResult<MemberCredits> {
        if !principal.can(Action::ManageMembers) {
            return Err(CoreError::Forbidden(
                "only an administrator can set credit caps".into(),
            ));
        }
        if cap.is_some_and(|units| !(0..=MAX_CREDIT_UNITS).contains(&units)) {
            return Err(CoreError::InvalidInput("invalid member credit cap".into()));
        }
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let space = &principal.space_id;
            let target = get_member_in(&tx, &member)?;
            if &target.space_id != space || !target.is_active() {
                return Err(CoreError::NotFound(format!("active member {member}")));
            }
            let target_role = target.role;
            let auth = Authorize::with_token(
                principal.member_id.clone(),
                principal.token_id,
                move |actor, _| {
                    if actor.role.can_manage(target_role) {
                        Ok(())
                    } else {
                        Err(CoreError::Forbidden(
                            "cannot manage this member's credit cap".into(),
                        ))
                    }
                },
            );
            authorize_in(&tx, Some(auth), space, Some(&target))?;
            tx.execute(
                "INSERT INTO model_credit_members (member_id, cap) VALUES (?1, ?2)
                 ON CONFLICT (member_id) DO UPDATE SET cap = excluded.cap",
                params![member.as_str(), cap],
            )
            .map_err(storage)?;
            audit::insert(
                &tx,
                Some(&principal.member_id),
                "model_credit.set_cap",
                member.as_str(),
                &serde_json::json!({ "cap": cap }),
            )?;
            let view = member_credits(&tx, member)?;
            tx.commit().map_err(storage)?;
            Ok(view)
        })
        .await
    }

    pub(crate) async fn credit_pool(&self, principal: Principal) -> CoreResult<CreditPool> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let space = &principal.space_id;
            let available = tx
                .query_row(
                    "SELECT COALESCE(SUM(remaining), 0) FROM model_credit_batches
                 WHERE space_id = ?1 AND (expires_at IS NULL OR expires_at > ?2)",
                    params![space.as_str(), now_ms()],
                    |r| r.get(0),
                )
                .map_err(storage)?;
            let members = if principal.can(Action::ViewAudit) {
                let mut stmt = tx
                    .prepare(
                        "SELECT m.id, COALESCE(c.committed, 0), c.cap FROM members m
                     LEFT JOIN model_credit_members c ON c.member_id = m.id
                     WHERE m.space_id = ?1 ORDER BY m.created_at, m.id",
                    )
                    .map_err(storage)?;
                let members = stmt
                    .query_map([space.as_str()], |r| {
                        Ok(MemberCredits {
                            member_id: MemberId(r.get(0)?),
                            committed: r.get(1)?,
                            cap: r.get(2)?,
                        })
                    })
                    .map_err(storage)?
                    .collect::<Result<_, _>>()
                    .map_err(storage)?;
                Some(members)
            } else {
                None
            };
            Ok(CreditPool {
                available,
                debt: debt(&tx, space)?,
                me: member_credits(&tx, principal.member_id)?,
                members,
            })
        })
        .await
    }

    pub(crate) async fn list_credit_calls(
        &self,
        principal: Principal,
        limit: u32,
    ) -> CoreResult<Vec<CreditCall>> {
        self.read(move |conn| {
            let filter = if principal.can(Action::ViewAudit) {
                None
            } else {
                Some(principal.member_id.as_str())
            };
            let predicate = if filter.is_some() {
                "member_id = ?2"
            } else {
                "?2 IS NULL"
            };
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT id, member_id, session_id, turn_id, provider, model, reserved, charged,
                        state, usage, created_at, settled_at
                 FROM model_credit_calls WHERE space_id = ?1 AND {predicate}
                 AND NOT EXISTS (SELECT 1 FROM session_access a WHERE a.session_id = model_credit_calls.session_id
                                 AND a.private = 1 AND a.owner_id <> ?4)
                 ORDER BY id DESC LIMIT ?3",
                ))
                .map_err(storage)?;
            stmt.query_map(params![principal.space_id.as_str(), filter, limit, principal.member_id.as_str()], |r| {
                let usage: Option<String> = r.get(9)?;
                Ok(CreditCall {
                    id: r.get(0)?,
                    member_id: MemberId(r.get(1)?),
                    session_id: SessionId(r.get(2)?),
                    turn_id: TurnId(r.get(3)?),
                    provider: r.get(4)?,
                    model: r.get(5)?,
                    reserved: r.get(6)?,
                    charged: r.get(7)?,
                    state: parse_enum(8, &r.get::<_, String>(8)?)?,
                    usage: usage
                        .as_deref()
                        .map(|json| from_json(9, json))
                        .transpose()?,
                    created_at: r.get(10)?,
                    settled_at: r.get(11)?,
                })
            })
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
        })
        .await
    }

    pub(crate) async fn reserve_model_credit(&self, call: CreditReservation) -> CoreResult<()> {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let space = tx.query_row(
                "SELECT space_id FROM sessions WHERE id = ?1",
                [call.session_id.as_str()], |r| Ok(SpaceId(r.get(0)?)),
            ).optional().map_err(storage)?
                .ok_or_else(|| CoreError::NotFound("credit session no longer exists".into()))?;
            let member = get_member_in(&tx, &call.member_id)?;
            if member.space_id != space || !member.is_active() || !member.role.can(Action::PromptSession) {
                return Err(CoreError::Forbidden("the turn's member cannot use shared model credit".into()));
            }
            let account = member_credits(&tx, member.id)?;
            let committed = add_units(account.committed, call.units)?;
            if account.cap.is_some_and(|cap| committed > cap) {
                return Err(CoreError::LimitExceeded("member's shared model credit cap reached".into()));
            }
            if debt(&tx, &space)? > 0 {
                return Err(CoreError::LimitExceeded("space has unpaid model usage".into()));
            }
            let now = now_ms();
            tx.execute(
                "INSERT INTO model_credit_calls
                    (id, space_id, member_id, session_id, turn_id, provider, model, reserved, state, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'held', ?9)",
                params![call.id, space.as_str(), account.member_id.as_str(), call.session_id.as_str(),
                        call.turn_id.as_str(), call.provider, call.model, call.units, now],
            ).map_err(storage)?;
            if take_batches(&tx, &space, call.units, now, Some(&call.id))? != 0 {
                return Err(CoreError::LimitExceeded("space has insufficient shared model credit".into()));
            }
            tx.execute(
                "INSERT INTO model_credit_members (member_id, committed) VALUES (?1, ?2)
                 ON CONFLICT (member_id) DO UPDATE SET committed = excluded.committed",
                params![account.member_id.as_str(), committed],
            ).map_err(storage)?;
            tx.commit().map_err(storage)
        }).await
    }

    pub(crate) async fn settle_model_credit(
        &self,
        call_id: String,
        settlement: CreditSettlement,
    ) -> CoreResult<()> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let held: Option<(SpaceId, MemberId, i64)> = tx
                .query_row(
                    "SELECT space_id, member_id, reserved FROM model_credit_calls
                 WHERE id = ?1 AND state = 'held'",
                    [&call_id],
                    |r| Ok((SpaceId(r.get(0)?), MemberId(r.get(1)?), r.get(2)?)),
                )
                .optional()
                .map_err(storage)?;
            let Some((space, member, reserved)) = held else {
                return Ok(());
            };
            let (charged, state, usage) = match settlement {
                CreditSettlement::Measured { units, usage } => (
                    units,
                    CreditCallState::Measured,
                    Some(serde_json::to_string(&usage).map_err(storage)?),
                ),
                CreditSettlement::Rejected => (0, CreditCallState::Rejected, None),
                CreditSettlement::Unverified => (reserved, CreditCallState::Unverified, None),
            };
            let now = now_ms();
            match charged.cmp(&reserved) {
                std::cmp::Ordering::Less => {
                    return_to_batches(&tx, &space, &call_id, reserved - charged, now)?
                }
                std::cmp::Ordering::Equal => {}
                std::cmp::Ordering::Greater => {
                    let unpaid = take_batches(&tx, &space, charged - reserved, now, None)?;
                    if unpaid > 0 {
                        write_debt(&tx, &space, add_units(debt(&tx, &space)?, unpaid)?)?;
                    }
                }
            }
            let account = member_credits(&tx, member)?;
            let committed = add_units(account.committed - reserved, charged)?;
            tx.execute(
                "UPDATE model_credit_members SET committed = ?2 WHERE member_id = ?1",
                params![account.member_id.as_str(), committed],
            )
            .map_err(storage)?;
            tx.execute(
                "UPDATE model_credit_calls SET state = ?2, charged = ?3, usage = ?4, settled_at = ?5
                 WHERE id = ?1",
                params![call_id, enum_str(&state), charged, usage, now],
            ).map_err(storage)?;
            tx.execute(
                "DELETE FROM model_credit_holds WHERE call_id = ?1",
                [&call_id],
            )
            .map_err(storage)?;
            tx.commit().map_err(storage)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;
    use om_core::auth::Role;
    use om_core::session::SessionConfig;

    #[tokio::test]
    async fn measured_overage_and_expired_refund_survive_reopening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("credits.db");
        let db = Db::open(&path).unwrap();
        let space = db.ensure_space("credits").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, token) = auth
            .bootstrap_owner(&space, "Owner", "test")
            .await
            .unwrap()
            .unwrap();
        let owner = auth.authenticate(&token.secret).await.unwrap();
        let second = auth
            .add_member(&owner, "Second", Role::Member)
            .await
            .unwrap();
        let config = SessionConfig {
            harness_id: "mock".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            workspace_id: None,
            model: None,
            sandbox: Default::default(),
            title: None,
        };
        let (session, _) = db.create_session(space, config, None).await.unwrap();
        let early = AddCreditBatch {
            reference: "early".into(),
            units: 52,
            expires_at: Some(now_ms() + 60_000),
        };
        let late = AddCreditBatch {
            reference: "late".into(),
            units: 48,
            expires_at: None,
        };
        db.add_credit_batch(owner.clone(), early).await.unwrap();
        db.add_credit_batch(owner.clone(), late).await.unwrap();
        for (id, member, units) in [("a", owner.member_id.clone(), 60), ("b", second.id, 40)] {
            db.reserve_model_credit(CreditReservation {
                id: id.into(),
                session_id: session.id.clone(),
                turn_id: TurnId::new(),
                member_id: member,
                provider: "upstream".into(),
                model: "model".into(),
                units,
            })
            .await
            .unwrap();
        }
        let measured = |units| CreditSettlement::Measured {
            units,
            usage: ModelTokenUsage {
                input: units as u64,
                output: 0,
                cache_read: 0,
                cache_write: 0,
            },
        };
        db.settle_model_credit("b".into(), measured(70))
            .await
            .unwrap();
        assert_eq!(db.credit_pool(owner.clone()).await.unwrap().debt, 30);

        db.write(|conn| {
            conn.execute(
                "UPDATE model_credit_batches SET expires_at = 1 WHERE reference = 'early'",
                [],
            )
            .map_err(storage)?;
            Ok(())
        })
        .await
        .unwrap();
        // Only eight of the twenty returned units were from the unexpired batch.
        db.settle_model_credit("a".into(), measured(40))
            .await
            .unwrap();
        db.settle_model_credit("a".into(), CreditSettlement::Rejected)
            .await
            .unwrap();
        assert_eq!(db.credit_pool(owner.clone()).await.unwrap().debt, 22);
        db.add_credit_batch(
            owner.clone(),
            AddCreditBatch {
                reference: "refill".into(),
                units: 30,
                expires_at: None,
            },
        )
        .await
        .unwrap();
        drop(auth);
        drop(db);

        let reopened = Db::open(path).unwrap();
        let pool = reopened.credit_pool(owner.clone()).await.unwrap();
        assert_eq!((pool.available, pool.debt, pool.me.committed), (8, 0, 40));
        let calls = reopened.list_credit_calls(owner, 10).await.unwrap();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|call| call.state == CreditCallState::Measured)
        );
    }
}
