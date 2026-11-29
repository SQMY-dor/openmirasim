use super::members::get_member_in;
use super::{Db, from_json, parse_enum, storage};
use om_core::auth::{Action, Principal};
use om_core::credits::{MAX_CREDIT_UNITS, ModelTokenUsage};
use om_core::ids::MemberId;
use om_core::usage_dashboard::{
    DailyUsageRow, MemberUsageRow, ModelUsageRow, UsageFilter, UsageModel, UsageReceipt,
    UsageReport, UsageTotals,
};
use om_core::{CoreError, CoreResult};
use rusqlite::{Row, params};
use std::collections::{BTreeMap, BTreeSet};

const DAY_MS: i64 = 86_400_000;
const RECENT_LIMIT: i64 = 25;

fn window(filter: &UsageFilter, now: i64) -> CoreResult<(i64, i64)> {
    let until = filter.until_ms.unwrap_or((now / DAY_MS + 1) * DAY_MS);
    let from = filter
        .from_ms
        .unwrap_or((until.saturating_sub(7 * DAY_MS)).max(0));
    if from < 0 || until <= from || until > 8_640_000_000_000_000 {
        return Err(CoreError::InvalidInput("invalid usage date range".into()));
    }
    match (&filter.provider, &filter.model) {
        (None, None) => {}
        (Some(provider), Some(model))
            if !provider.is_empty()
                && provider.len() <= 32
                && !model.is_empty()
                && model.len() <= 256 => {}
        _ => {
            return Err(CoreError::InvalidInput(
                "supply a provider and model together".into(),
            ));
        }
    }
    Ok((from, until))
}

fn totals(row: &Row<'_>) -> rusqlite::Result<UsageTotals> {
    // SQLite stores integer aggregates as i64; reject corrupt negative counts.
    let count = |index| {
        let stored = row.get::<_, i64>(index)?;
        u64::try_from(stored).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(index, stored))
    };
    Ok(UsageTotals {
        measured: count(4)?,
        held: count(5)?,
        rejected: count(6)?,
        unverified: count(7)?,
        charged: row.get(8)?,
        pending: row.get(9)?,
        tokens: ModelTokenUsage {
            input: count(10)?,
            output: count(11)?,
            cache_read: count(12)?,
            cache_write: count(13)?,
        },
    })
}

// The API uses JSON numbers. Fail explicitly if a total cannot be represented
// exactly by the client. Ledger amounts and token counts are nonnegative.
fn count_sum(left: u64, right: u64) -> CoreResult<u64> {
    left.checked_add(right)
        .filter(|&sum| sum <= MAX_CREDIT_UNITS as u64)
        .ok_or_else(|| CoreError::LimitExceeded("usage count exceeds supported range".into()))
}

fn credit_sum(left: i64, right: i64) -> CoreResult<i64> {
    left.checked_add(right)
        .filter(|&sum| sum <= MAX_CREDIT_UNITS)
        .ok_or_else(|| CoreError::LimitExceeded("usage charge exceeds supported range".into()))
}

fn accumulate(sum: &mut UsageTotals, group: &UsageTotals) -> CoreResult<()> {
    sum.measured = count_sum(sum.measured, group.measured)?;
    sum.held = count_sum(sum.held, group.held)?;
    sum.rejected = count_sum(sum.rejected, group.rejected)?;
    sum.unverified = count_sum(sum.unverified, group.unverified)?;
    sum.charged = credit_sum(sum.charged, group.charged)?;
    sum.pending = credit_sum(sum.pending, group.pending)?;
    sum.tokens.input = count_sum(sum.tokens.input, group.tokens.input)?;
    sum.tokens.output = count_sum(sum.tokens.output, group.tokens.output)?;
    sum.tokens.cache_read = count_sum(sum.tokens.cache_read, group.tokens.cache_read)?;
    sum.tokens.cache_write = count_sum(sum.tokens.cache_write, group.tokens.cache_write)?;
    Ok(())
}

impl Db {
    pub(crate) async fn usage_report(
        &self,
        principal: Principal,
        filter: UsageFilter,
        now: i64,
    ) -> CoreResult<UsageReport> {
        let (from_ms, until_ms) = window(&filter, now)?;
        if !principal.can(Action::ViewAudit)
            && filter
                .member_id
                .as_ref()
                .is_some_and(|id| id != &principal.member_id)
        {
            return Err(CoreError::Forbidden(
                "members can only view their own usage".into(),
            ));
        }
        let member = if principal.can(Action::ViewAudit) {
            filter.member_id
        } else {
            Some(principal.member_id.clone())
        };
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            if let Some(id) = &member
                && get_member_in(&tx, id)?.space_id != principal.space_id {
                return Err(CoreError::NotFound("member".into()));
            }
            let member_id = member.as_ref().map(MemberId::as_str);
            let scope = if member_id.is_some() { "c.member_id = ?2" } else { "?2 IS NULL" };
            let period = format!("c.space_id = ?1 AND {scope} AND c.created_at >= ?3 AND c.created_at < ?4");
            // Group all matching calls in SQLite. Only distinct provider/model/member/day
            // combinations reach the application, regardless of the receipt display limit.
            let mut stmt = tx.prepare(&format!(
                "SELECT (c.created_at / {DAY_MS}) * {DAY_MS} AS day, c.provider, c.model, c.member_id,
                    SUM(c.state = 'measured'), SUM(c.state = 'held'), SUM(c.state = 'rejected'), SUM(c.state = 'unverified'),
                    COALESCE(SUM(c.charged), 0), SUM(CASE WHEN c.state = 'held' THEN c.reserved ELSE 0 END),
                    COALESCE(SUM(json_extract(c.usage, '$.input')), 0), COALESCE(SUM(json_extract(c.usage, '$.output')), 0),
                    COALESCE(SUM(json_extract(c.usage, '$.cache_read')), 0), COALESCE(SUM(json_extract(c.usage, '$.cache_write')), 0)
                 FROM model_credit_calls c WHERE {period} GROUP BY day, c.provider, c.model, c.member_id"
            )).map_err(storage)?;
            let mut rows = stmt.query(params![principal.space_id.as_str(), member_id, from_ms, until_ms]).map_err(storage)?;
            let mut total = UsageTotals::default();
            let mut days = BTreeMap::new();
            let mut models = BTreeMap::new();
            let mut members = BTreeMap::new();
            let mut choices = BTreeSet::new();
            while let Some(row) = rows.next().map_err(storage)? {
                let model = UsageModel { provider: row.get(1).map_err(storage)?, model: row.get(2).map_err(storage)? };
                choices.insert(model.clone());
                if filter.provider.is_some() && (filter.provider.as_ref() != Some(&model.provider)
                    || filter.model.as_ref() != Some(&model.model)) {
                    continue;
                }
                let day: i64 = row.get(0).map_err(storage)?;
                let payer = MemberId(row.get(3).map_err(storage)?);
                let group = totals(row).map_err(storage)?;
                accumulate(&mut total, &group)?;
                accumulate(days.entry(day).or_default(), &group)?;
                accumulate(models.entry(model).or_default(), &group)?;
                accumulate(members.entry(payer).or_default(), &group)?;
            }
            // Financial aggregates cover the whole authorized ledger. Individual receipts
            // follow the existing session privacy rule and never include job identifiers.
            let mut receipts = tx.prepare(&format!(
                "SELECT c.created_at, c.member_id, c.provider, c.model, c.state, c.reserved, c.charged, c.usage
                 FROM model_credit_calls c WHERE {period}
                   AND (?5 IS NULL OR (c.provider = ?5 AND c.model = ?6))
                   AND NOT EXISTS (SELECT 1 FROM session_access a
                                   WHERE a.session_id = c.session_id AND a.private = 1 AND a.owner_id <> ?7)
                 ORDER BY c.created_at DESC, c.id DESC LIMIT ?8"
            )).map_err(storage)?;
            let recent = receipts.query_map(params![
                principal.space_id.as_str(), member_id, from_ms, until_ms, filter.provider,
                filter.model, principal.member_id.as_str(), RECENT_LIMIT
            ], |row| {
                Ok(UsageReceipt {
                    created_at: row.get(0)?, member_id: MemberId(row.get(1)?),
                    model: UsageModel { provider: row.get(2)?, model: row.get(3)? },
                    state: parse_enum(4, &row.get::<_, String>(4)?)?,
                    reserved: row.get(5)?, charged: row.get(6)?,
                    tokens: row.get::<_, Option<String>>(7)?.as_deref().map(|s| from_json(7,s)).transpose()?,
                })
            }).map_err(storage)?.collect::<Result<_, _>>().map_err(storage)?;
            Ok(UsageReport {
                from_ms, until_ms, totals: total,
                days: days.into_iter().map(|(day, totals)| DailyUsageRow { day, totals }).collect(),
                models: models.into_iter().map(|(model, totals)| ModelUsageRow { model, totals }).collect(),
                members: members.into_iter().map(|(member_id, totals)| MemberUsageRow { member_id, totals }).collect(),
                model_choices: choices.into_iter().collect(), recent,
            })
        }).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;
    use om_core::auth::Role;
    use om_core::session::SessionConfig;
    use om_core::session_sharing::ScopedSessionAccess;

    #[tokio::test]
    async fn usage_dashboard_scopes_history_and_filters_without_truncating_totals() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("usage.db")).unwrap();
        let auth = Auth::new(db.clone());
        let space = db.ensure_space("one").await.unwrap();
        let other = db.ensure_space("two").await.unwrap();
        let (_, owner_token) = auth
            .bootstrap_owner(&space, "Owner", "test")
            .await
            .unwrap()
            .unwrap();
        let owner = auth.authenticate(&owner_token.secret).await.unwrap();
        let (outside, _) = auth
            .bootstrap_owner(&other, "Other owner", "test")
            .await
            .unwrap()
            .unwrap();
        let person = auth
            .add_member(&owner, "Member", Role::Member)
            .await
            .unwrap();
        let token = auth
            .issue_token(&owner, &person.id, "test", None)
            .await
            .unwrap();
        let member = auth.authenticate(&token.secret).await.unwrap();
        let cfg = SessionConfig {
            harness_id: "mock".into(),
            cwd: ".".into(),
            workspace_id: None,
            model: None,
            sandbox: Default::default(),
            title: None,
        };
        let (public, _) = db
            .create_session(space.clone(), cfg.clone(), None)
            .await
            .unwrap();
        let policy = ScopedSessionAccess {
            private: true,
            shared: false,
            requester_approvals_only: true,
        };
        let (private, _) = db
            .create_session_with_access(
                space.clone(),
                cfg.clone(),
                Some(member.member_id.clone()),
                Some(policy),
                None,
            )
            .await
            .unwrap();
        let (other_session, _) = db.create_session(other.clone(), cfg, None).await.unwrap();
        let private_id = private.id.to_string();
        let outside_id = outside.id.clone();
        let owner_id = owner.member_id.clone();
        let member_id = member.member_id.clone();
        db.write(move |conn| {
            let mut insert = conn.prepare(
                "INSERT INTO model_credit_calls(id,space_id,member_id,session_id,turn_id,provider,model,reserved,charged,state,usage,created_at)
                 VALUES(?1,?2,?3,?4,'secret-turn','provider',?5,9,?6,?7,?8,?9)"
            ).map_err(storage)?;
            for index in 0..30 {
                insert.execute(params![format!("owner-{index}"), space.as_str(), owner_id.as_str(), public.id.as_str(), "alpha", 3, "measured",
                    r#"{"input":2,"output":1,"cache_read":3,"cache_write":4}"#, DAY_MS + index]).map_err(storage)?;
            }
            for (id, payer, session, state, charged, at) in [
                ("private-receipt", member_id.as_str(), private.id.as_str(), "unverified", Some(9), 2 * DAY_MS),
                ("held", member_id.as_str(), public.id.as_str(), "held", None, DAY_MS),
                ("reject", member_id.as_str(), public.id.as_str(), "rejected", Some(0), DAY_MS),
                ("future", member_id.as_str(), public.id.as_str(), "held", None, 3 * DAY_MS),
            ] {
                insert.execute(params![id,space.as_str(),payer,session,"beta",charged,state,None::<String>,at]).map_err(storage)?;
            }
            insert.execute(params!["outside",other.as_str(),outside.id.as_str(),other_session.id.as_str(),
                "secret-outside-model",None::<i64>,"held",None::<String>,DAY_MS]).map_err(storage)?;
            Ok(())
        }).await.unwrap();
        let filter = UsageFilter {
            from_ms: Some(DAY_MS),
            until_ms: Some(3 * DAY_MS),
            ..Default::default()
        };
        let report = db
            .usage_report(owner.clone(), filter.clone(), 0)
            .await
            .unwrap();
        assert_eq!(
            (
                report.totals.measured,
                report.totals.held,
                report.totals.unverified,
                report.totals.rejected
            ),
            (30, 1, 1, 1)
        );
        assert_eq!((report.totals.charged, report.totals.pending), (99, 9));
        assert_eq!(
            report.totals.tokens,
            ModelTokenUsage {
                input: 60,
                output: 30,
                cache_read: 90,
                cache_write: 120
            }
        );
        assert_eq!(
            (
                report.days.len(),
                report.models.len(),
                report.members.len(),
                report.recent.len()
            ),
            (2, 2, 2, 25)
        );
        let json = serde_json::to_string(&report).unwrap();
        for secret in [
            &private_id[..],
            "secret-turn",
            "private-receipt",
            "secret-outside-model",
        ] {
            assert!(!json.contains(secret));
        }
        let beta = UsageFilter {
            provider: Some("provider".into()),
            model: Some("beta".into()),
            ..filter.clone()
        };
        let admin_beta = db.usage_report(owner.clone(), beta, 0).await.unwrap();
        assert_eq!(
            (
                admin_beta.model_choices.len(),
                admin_beta.totals.charged,
                admin_beta.recent.len()
            ),
            (2, 9, 2)
        );
        let mine = db
            .usage_report(member.clone(), filter.clone(), 0)
            .await
            .unwrap();
        assert_eq!(
            (mine.models.len(), mine.members.len(), mine.recent.len()),
            (1, 1, 3)
        );
        assert_eq!(mine.members[0].member_id, member.member_id);
        assert_eq!(
            mine.recent[0].state,
            om_core::credits::CreditCallState::Unverified
        );
        let their_usage = UsageFilter {
            member_id: Some(owner.member_id.clone()),
            ..filter.clone()
        };
        assert!(matches!(
            db.usage_report(member, their_usage, 0).await,
            Err(CoreError::Forbidden(_))
        ));
        let outside = UsageFilter {
            member_id: Some(outside_id),
            ..filter
        };
        assert!(matches!(
            db.usage_report(owner, outside, 0).await,
            Err(CoreError::NotFound(_))
        ));
    }
}
