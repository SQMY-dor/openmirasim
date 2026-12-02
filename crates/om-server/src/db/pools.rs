//! Subscription pools and their accounts (schema v9, Phase 5A).
//!
//! Every change runs in one `BEGIN IMMEDIATE` transaction together with its permission
//! check (the actor must currently hold `ManageSpace` in the pool's space) and its audit
//! entry. Pools of another space look like `NotFound`.

use super::members::authorize_in;
use super::{Authorize, Db, audit, enum_str, from_json, parse_enum, storage, to_json};
use om_core::auth::Action;
use om_core::ids::{MemberId, PoolAccountId, PoolId, SpaceId};
use om_core::subscription_pool::{
    MAX_ACCOUNTS_PER_POOL, MAX_POOLS_PER_SPACE, PoolAccountState, PoolAccountSummary,
    SubscriptionPool, UpdatePoolRequest, validate_drain_threshold, validate_name,
};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::fmt;

/// An account row: its public part plus the encrypted secret.
#[derive(Clone, PartialEq)]
pub struct StoredPoolAccount {
    pub summary: PoolAccountSummary,
    /// `CredentialCipher` envelope of the account's secret, bound to its id.
    pub secret_ciphertext: String,
}

impl fmt::Debug for StoredPoolAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredPoolAccount")
            .field("summary", &self.summary)
            .finish_non_exhaustive()
    }
}

/// Persisted routing state of one account.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredAccountState {
    pub account_id: PoolAccountId,
    pub state: PoolAccountState,
    pub window_used_pct: Option<f32>,
    pub window_started_at: Option<i64>,
    pub requests_in_window: u32,
    pub last_used_at: Option<i64>,
}

/// A pool with its accounts (priority order) and their saved states.
#[derive(Debug, Clone, PartialEq)]
pub struct PoolSnapshot {
    pub pool: SubscriptionPool,
    pub accounts: Vec<(StoredPoolAccount, Option<StoredAccountState>)>,
}

/// Changes to an account; `None` leaves a field alone.
#[derive(Default, Clone)]
pub struct AccountChange {
    pub label: Option<String>,
    pub enabled: Option<bool>,
    pub max_concurrency: Option<u32>,
    /// `Some(None)` removes the cap.
    pub soft_limit_requests_5h: Option<Option<u32>>,
    /// New `(ciphertext, has_egress_proxy)`.
    pub secret: Option<(String, bool)>,
}

const POOL_COLS: &str = "id, space_id, name, provider, strategy, drain_threshold_pct,
    sticky_ttl_secs, fallback_pool_id, is_default, enabled, created_at, updated_at,
    rate_limit_placement, session_affinity";
const ACCOUNT_COLS: &str = "id, pool_id, label, priority, kind, upstream_base_url,
    has_egress_proxy, max_concurrency, soft_limit_requests_5h, enabled, created_at,
    updated_at, secret_ciphertext";

fn pool_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SubscriptionPool> {
    Ok(SubscriptionPool {
        id: PoolId(r.get(0)?),
        space_id: SpaceId(r.get(1)?),
        name: r.get(2)?,
        provider: r.get(3)?,
        strategy: parse_enum(4, &r.get::<_, String>(4)?)?,
        drain_threshold_pct: r.get(5)?,
        sticky_ttl_secs: r.get(6)?,
        fallback_pool_id: r.get::<_, Option<String>>(7)?.map(PoolId),
        is_default: r.get(8)?,
        enabled: r.get(9)?,
        created_at: r.get(10)?,
        updated_at: r.get(11)?,
        rate_limit_placement: parse_enum(12, &r.get::<_, String>(12)?)?,
        session_affinity: parse_enum(13, &r.get::<_, String>(13)?)?,
    })
}

fn account_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredPoolAccount> {
    Ok(StoredPoolAccount {
        summary: PoolAccountSummary {
            id: PoolAccountId(r.get(0)?),
            pool_id: PoolId(r.get(1)?),
            label: r.get(2)?,
            priority: r.get(3)?,
            kind: parse_enum(4, &r.get::<_, String>(4)?)?,
            upstream_base_url: r.get(5)?,
            has_egress_proxy: r.get(6)?,
            max_concurrency: r.get(7)?,
            soft_limit_requests_5h: r.get(8)?,
            enabled: r.get(9)?,
            created_at: r.get(10)?,
            updated_at: r.get(11)?,
        },
        secret_ciphertext: r.get(12)?,
    })
}

fn state_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredAccountState> {
    Ok(StoredAccountState {
        account_id: PoolAccountId(r.get(0)?),
        state: from_json(1, &r.get::<_, String>(1)?)?,
        window_used_pct: r.get::<_, Option<f64>>(2)?.map(|v| v as f32),
        window_started_at: r.get(3)?,
        requests_in_window: r.get(4)?,
        last_used_at: r.get(5)?,
    })
}

fn get_pool_in(conn: &Connection, id: &PoolId) -> CoreResult<SubscriptionPool> {
    conn.query_row(
        &format!("SELECT {POOL_COLS} FROM subscription_pools WHERE id = ?1"),
        [id.as_str()],
        pool_from_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound(format!("pool {id}")))
}

fn get_account_in(conn: &Connection, id: &PoolAccountId) -> CoreResult<StoredPoolAccount> {
    conn.query_row(
        &format!("SELECT {ACCOUNT_COLS} FROM pool_accounts WHERE id = ?1"),
        [id.as_str()],
        account_from_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound(format!("pool account {id}")))
}

fn snapshot_in(conn: &Connection, pool: SubscriptionPool) -> CoreResult<PoolSnapshot> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {ACCOUNT_COLS} FROM pool_accounts WHERE pool_id = ?1 ORDER BY priority, id"
        ))
        .map_err(storage)?;
    let accounts = stmt
        .query_map([pool.id.as_str()], account_from_row)
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let mut st = conn
        .prepare(
            "SELECT account_id, state, window_used_pct, window_started_at, requests_in_window,
                    last_used_at
             FROM pool_account_states WHERE account_id = ?1",
        )
        .map_err(storage)?;
    let mut out = Vec::with_capacity(accounts.len());
    for a in accounts {
        // A state that no longer parses (e.g. written by a newer server) is dropped:
        // the account then starts `Ready`, which is safe.
        let state = st
            .query_row([a.summary.id.as_str()], state_from_row)
            .optional()
            .unwrap_or(None);
        out.push((a, state));
    }
    Ok(PoolSnapshot {
        pool,
        accounts: out,
    })
}

/// The actor must be active in `space` and hold `ManageSpace` there now.
fn require_admin(tx: &Transaction<'_>, auth: Authorize, space: &SpaceId) -> CoreResult<()> {
    let inner = auth.check;
    let wrapped = Authorize {
        actor: auth.actor,
        token_id: auth.token_id,
        check: Box::new(move |actor, target| {
            if !actor.role.can(Action::ManageSpace) {
                return Err(CoreError::Forbidden(
                    "managing subscription pools needs the owner role".into(),
                ));
            }
            inner(actor, target)
        }),
    };
    authorize_in(tx, Some(wrapped), space, None).map(|_| ())
}

/// A pool the actor may manage: other spaces' pools look like `NotFound`.
fn pool_for_admin(
    tx: &Transaction<'_>,
    auth: Authorize,
    id: &PoolId,
) -> CoreResult<SubscriptionPool> {
    let pool = get_pool_in(tx, id)?;
    require_admin(tx, auth, &pool.space_id).map_err(|e| match e {
        CoreError::NotFound(_) => CoreError::NotFound(format!("pool {id}")),
        other => other,
    })?;
    Ok(pool)
}

/// Checks that `fallback` can back `pool`: same space and provider, and following
/// fallbacks from it never comes back to `pool`.
fn check_fallback(conn: &Connection, pool: &SubscriptionPool, fallback: &PoolId) -> CoreResult<()> {
    if fallback == &pool.id {
        return Err(CoreError::InvalidInput(
            "a pool cannot fall back to itself".into(),
        ));
    }
    let fb = match get_pool_in(conn, fallback) {
        Ok(p) if p.space_id == pool.space_id => p,
        Ok(_) | Err(CoreError::NotFound(_)) => {
            return Err(CoreError::NotFound(format!("pool {fallback}")));
        }
        Err(e) => return Err(e),
    };
    if fb.provider != pool.provider {
        return Err(CoreError::InvalidInput(
            "the fallback pool must serve the same provider".into(),
        ));
    }
    let mut next = fb.fallback_pool_id;
    for _ in 0..=MAX_POOLS_PER_SPACE {
        match next {
            None => return Ok(()),
            Some(id) if id == pool.id => {
                return Err(CoreError::InvalidInput(
                    "fallback pools must not form a cycle".into(),
                ));
            }
            Some(id) => next = get_pool_in(conn, &id)?.fallback_pool_id,
        }
    }
    Err(CoreError::InvalidInput("fallback chain is too long".into()))
}

fn make_default_in(tx: &Transaction<'_>, pool: &SubscriptionPool) -> CoreResult<()> {
    tx.execute(
        "UPDATE subscription_pools SET is_default = 0
         WHERE space_id = ?1 AND provider = ?2 AND id <> ?3 AND is_default = 1",
        params![pool.space_id.as_str(), pool.provider, pool.id.as_str()],
    )
    .map_err(storage)?;
    tx.execute(
        "UPDATE subscription_pools SET is_default = 1 WHERE id = ?1",
        [pool.id.as_str()],
    )
    .map_err(storage)?;
    Ok(())
}

fn unique_name(e: rusqlite::Error, name: &str) -> CoreError {
    match e {
        rusqlite::Error::SqliteFailure(f, _)
            if f.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            CoreError::InvalidInput(format!(
                "a pool named `{name}` already exists in this space"
            ))
        }
        other => storage(other),
    }
}

/// An explicit destination, or a provider whose default pool is resolved at commit time.
pub(crate) enum ImportPool {
    Existing(PoolId),
    DefaultOrNew(SubscriptionPool),
}

fn insert_pool_in(
    tx: &Transaction<'_>,
    pool: &SubscriptionPool,
    actor: &MemberId,
) -> CoreResult<()> {
    validate_name("pool name", &pool.name)?;
    validate_drain_threshold(pool.drain_threshold_pct)?;
    let count: i64 = tx
        .query_row(
            "SELECT COUNT(*) FROM subscription_pools WHERE space_id = ?1",
            [pool.space_id.as_str()],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if count as usize >= MAX_POOLS_PER_SPACE {
        return Err(CoreError::LimitExceeded(format!(
            "a space holds at most {MAX_POOLS_PER_SPACE} pools"
        )));
    }
    if let Some(fb) = &pool.fallback_pool_id {
        check_fallback(tx, pool, fb)?;
    }
    let has_default: bool = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM subscription_pools
             WHERE space_id = ?1 AND provider = ?2 AND is_default = 1)",
            params![pool.space_id.as_str(), pool.provider],
            |r| r.get(0),
        )
        .map_err(storage)?;
    tx.execute(
        "INSERT INTO subscription_pools (id, space_id, name, provider, strategy,
             drain_threshold_pct, sticky_ttl_secs, fallback_pool_id, is_default,
             enabled, created_at, updated_at, rate_limit_placement, session_affinity)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?10, ?10, ?11, ?12)",
        params![
            pool.id.as_str(),
            pool.space_id.as_str(),
            pool.name,
            pool.provider,
            enum_str(&pool.strategy),
            pool.drain_threshold_pct,
            pool.sticky_ttl_secs,
            pool.fallback_pool_id.as_ref().map(|p| p.as_str()),
            pool.enabled,
            pool.created_at,
            enum_str(&pool.rate_limit_placement),
            enum_str(&pool.session_affinity),
        ],
    )
    .map_err(|e| unique_name(e, &pool.name))?;
    if pool.is_default || !has_default {
        make_default_in(tx, pool)?;
    }
    audit::insert(
        tx,
        Some(actor),
        "pool.created",
        pool.id.as_str(),
        &serde_json::json!({"name": pool.name, "provider": pool.provider}),
    )?;
    Ok(())
}

fn insert_account_in(
    tx: &Transaction<'_>,
    pool: &SubscriptionPool,
    account: &mut StoredPoolAccount,
    priority: Option<u32>,
    actor: &MemberId,
) -> CoreResult<()> {
    validate_name("account label", &account.summary.label)?;
    account.summary.pool_id = pool.id.clone();
    match account.summary.kind {
        om_core::subscription_pool::PoolAccountKind::ClaudeOauth
            if !pool.provider.eq_ignore_ascii_case("anthropic") =>
        {
            return Err(CoreError::InvalidInput(
                "claude_oauth accounts can only be added to an anthropic pool".into(),
            ));
        }
        om_core::subscription_pool::PoolAccountKind::CodexOauth
            if pool.provider.eq_ignore_ascii_case("anthropic") =>
        {
            return Err(CoreError::InvalidInput(
                "codex_oauth accounts can only be added to an OpenAI-compatible pool".into(),
            ));
        }
        _ => {}
    }
    let (count, max_priority): (i64, Option<i64>) = tx
        .query_row(
            "SELECT COUNT(*), MAX(priority) FROM pool_accounts WHERE pool_id = ?1",
            [pool.id.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(storage)?;
    if count as usize >= MAX_ACCOUNTS_PER_POOL {
        return Err(CoreError::LimitExceeded(format!(
            "a pool holds at most {MAX_ACCOUNTS_PER_POOL} accounts"
        )));
    }
    account.summary.priority = match priority {
        Some(p) => p,
        None => max_priority.map_or(0, |m| (m + 1).min(u32::MAX as i64) as u32),
    };
    let s = &account.summary;
    tx.execute(
        "INSERT INTO pool_accounts (id, pool_id, label, priority, kind,
             secret_ciphertext, upstream_base_url, has_egress_proxy, max_concurrency,
             soft_limit_requests_5h, enabled, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
        params![
            s.id.as_str(),
            s.pool_id.as_str(),
            s.label,
            s.priority,
            enum_str(&s.kind),
            account.secret_ciphertext,
            s.upstream_base_url,
            s.has_egress_proxy,
            s.max_concurrency,
            s.soft_limit_requests_5h,
            s.enabled,
            s.created_at,
        ],
    )
    .map_err(storage)?;
    audit::insert(
        tx,
        Some(actor),
        "pool.account_added",
        s.id.as_str(),
        &serde_json::json!({"pool_id": s.pool_id, "label": s.label, "kind": s.kind}),
    )?;
    Ok(())
}

impl Db {
    /// Creates a pool. It becomes the space's default for its provider when
    /// `pool.is_default` is set or the provider has no default yet.
    pub async fn create_pool(
        &self,
        pool: SubscriptionPool,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPool> {
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            require_admin(&tx, auth, &pool.space_id)?;
            insert_pool_in(&tx, &pool, &actor)?;
            let created = get_pool_in(&tx, &pool.id)?;
            tx.commit().map_err(storage)?;
            Ok(created)
        })
        .await
    }

    /// Applies the present fields of `req` to a pool.
    pub async fn update_pool(
        &self,
        id: &PoolId,
        req: UpdatePoolRequest,
        auth: Authorize,
    ) -> CoreResult<SubscriptionPool> {
        if let Some(name) = &req.name {
            validate_name("pool name", name)?;
        }
        if let Some(pct) = req.drain_threshold_pct {
            validate_drain_threshold(pct)?;
        }
        let id = id.clone();
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let mut pool = pool_for_admin(&tx, auth, &id)?;
            if let Some(name) = req.name.clone() {
                pool.name = name;
            }
            if let Some(s) = req.strategy {
                pool.strategy = s;
            }
            if let Some(p) = req.drain_threshold_pct {
                pool.drain_threshold_pct = p;
            }
            if let Some(t) = req.sticky_ttl_secs {
                pool.sticky_ttl_secs = t;
            }
            if let Some(r) = req.rate_limit_placement {
                pool.rate_limit_placement = r;
            }
            if let Some(a) = req.session_affinity {
                pool.session_affinity = a;
            }
            if req.clear_fallback == Some(true) {
                pool.fallback_pool_id = None;
            } else if let Some(fb) = req.fallback_pool_id.clone() {
                check_fallback(&tx, &pool, &fb)?;
                pool.fallback_pool_id = Some(fb);
            }
            if let Some(e) = req.enabled {
                pool.enabled = e;
            }
            pool.updated_at = now_ms();
            tx.execute(
                "UPDATE subscription_pools SET name = ?2, strategy = ?3,
                     drain_threshold_pct = ?4, sticky_ttl_secs = ?5, fallback_pool_id = ?6,
                     enabled = ?7, updated_at = ?8, rate_limit_placement = ?9,
                     session_affinity = ?10
                 WHERE id = ?1",
                params![
                    id.as_str(),
                    pool.name,
                    enum_str(&pool.strategy),
                    pool.drain_threshold_pct,
                    pool.sticky_ttl_secs,
                    pool.fallback_pool_id.as_ref().map(|p| p.as_str()),
                    pool.enabled,
                    pool.updated_at,
                    enum_str(&pool.rate_limit_placement),
                    enum_str(&pool.session_affinity),
                ],
            )
            .map_err(|e| unique_name(e, &pool.name))?;
            if req.make_default == Some(true) {
                make_default_in(&tx, &pool)?;
            }
            audit::insert(
                &tx,
                Some(&actor),
                "pool.updated",
                id.as_str(),
                &serde_json::to_value(&req).unwrap_or_default(),
            )?;
            let updated = get_pool_in(&tx, &id)?;
            tx.commit().map_err(storage)?;
            Ok(updated)
        })
        .await
    }

    /// Deletes a pool and its accounts. Pools falling back to it lose their fallback; if
    /// it was the default, the oldest remaining pool for the provider takes over.
    pub async fn delete_pool(&self, id: &PoolId, auth: Authorize) -> CoreResult<SubscriptionPool> {
        let id = id.clone();
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let pool = pool_for_admin(&tx, auth, &id)?;
            audit::insert(
                &tx,
                Some(&actor),
                "pool.deleted",
                id.as_str(),
                &serde_json::json!({"name": pool.name, "provider": pool.provider}),
            )?;
            tx.execute(
                "DELETE FROM subscription_pools WHERE id = ?1",
                [id.as_str()],
            )
            .map_err(storage)?;
            if pool.is_default {
                tx.execute(
                    "UPDATE subscription_pools SET is_default = 1 WHERE id = (
                         SELECT id FROM subscription_pools WHERE space_id = ?1 AND provider = ?2
                         ORDER BY created_at, id LIMIT 1)",
                    params![pool.space_id.as_str(), pool.provider],
                )
                .map_err(storage)?;
            }
            tx.commit().map_err(storage)?;
            Ok(pool)
        })
        .await
    }

    pub async fn get_pool(&self, id: &PoolId) -> CoreResult<SubscriptionPool> {
        let id = id.clone();
        self.read(move |conn| get_pool_in(conn, &id)).await
    }

    /// A space's pools by name.
    pub async fn list_pools(&self, space_id: &SpaceId) -> CoreResult<Vec<SubscriptionPool>> {
        let space_id = space_id.clone();
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {POOL_COLS} FROM subscription_pools WHERE space_id = ?1 ORDER BY name"
                ))
                .map_err(storage)?;
            stmt.query_map([space_id.as_str()], pool_from_row)
                .map_err(storage)?
                .collect::<Result<_, _>>()
                .map_err(storage)
        })
        .await
    }

    /// One pool with its accounts and saved states, read in one snapshot.
    pub async fn load_pool(&self, id: &PoolId) -> CoreResult<PoolSnapshot> {
        let id = id.clone();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let pool = get_pool_in(&tx, &id)?;
            snapshot_in(&tx, pool)
        })
        .await
    }

    /// Every pool of every space, for the router at startup.
    pub async fn load_all_pools(&self) -> CoreResult<Vec<PoolSnapshot>> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let pools = {
                let mut stmt = tx
                    .prepare(&format!(
                        "SELECT {POOL_COLS} FROM subscription_pools ORDER BY space_id, id"
                    ))
                    .map_err(storage)?;
                stmt.query_map([], pool_from_row)
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?
            };
            pools.into_iter().map(|p| snapshot_in(&tx, p)).collect()
        })
        .await
    }

    /// Adds an account (its id must be the one its secret was encrypted for). With no
    /// priority it goes after the pool's last account.
    pub async fn add_pool_account(
        &self,
        mut account: StoredPoolAccount,
        priority: Option<u32>,
        auth: Authorize,
    ) -> CoreResult<StoredPoolAccount> {
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let pool = pool_for_admin(&tx, auth, &account.summary.pool_id)?;
            insert_account_in(&tx, &pool, &mut account, priority, &actor)?;
            let stored = get_account_in(&tx, &account.summary.id)?;
            tx.commit().map_err(storage)?;
            Ok(stored)
        })
        .await
    }

    /// Resolve the destination and commit every imported account and audit entry together.
    pub(crate) async fn import_pool_accounts(
        &self,
        space: &SpaceId,
        target: ImportPool,
        accounts: Vec<StoredPoolAccount>,
        auth: Authorize,
    ) -> CoreResult<(PoolId, bool)> {
        let space = space.clone();
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            require_admin(&tx, auth, &space)?;
            let (pool, created) = match target {
                ImportPool::Existing(id) => {
                    let pool = get_pool_in(&tx, &id)?;
                    if pool.space_id != space {
                        return Err(CoreError::NotFound(format!("pool {id}")));
                    }
                    (pool, false)
                }
                ImportPool::DefaultOrNew(proposed) => {
                    let existing = tx.query_row(
                        &format!("SELECT {POOL_COLS} FROM subscription_pools WHERE space_id = ?1 AND provider = ?2 ORDER BY is_default DESC, name, id LIMIT 1"),
                        params![space.as_str(), proposed.provider],
                        pool_from_row,
                    ).optional().map_err(storage)?;
                    match existing {
                        Some(pool) => (pool, false),
                        None => {
                            insert_pool_in(&tx, &proposed, &actor)?;
                            (proposed, true)
                        }
                    }
                }
            };
            for mut account in accounts {
                insert_account_in(&tx, &pool, &mut account, None, &actor)?;
            }
            tx.commit().map_err(storage)?;
            Ok((pool.id, created))
        }).await
    }

    /// Applies `change` to an account. Replacing the secret also clears its saved state.
    pub async fn update_pool_account(
        &self,
        id: &PoolAccountId,
        change: AccountChange,
        auth: Authorize,
    ) -> CoreResult<StoredPoolAccount> {
        if let Some(label) = &change.label {
            validate_name("account label", label)?;
        }
        let id = id.clone();
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let mut acc = get_account_in(&tx, &id)?;
            pool_for_admin(&tx, auth, &acc.summary.pool_id).map_err(|e| match e {
                CoreError::NotFound(_) => CoreError::NotFound(format!("pool account {id}")),
                other => other,
            })?;
            let s = &mut acc.summary;
            if let Some(l) = change.label.clone() {
                s.label = l;
            }
            if let Some(e) = change.enabled {
                s.enabled = e;
            }
            if let Some(m) = change.max_concurrency {
                s.max_concurrency = m;
            }
            if let Some(l) = change.soft_limit_requests_5h {
                s.soft_limit_requests_5h = l;
            }
            if let Some((ct, egress)) = change.secret.clone() {
                acc.secret_ciphertext = ct;
                acc.summary.has_egress_proxy = egress;
                tx.execute(
                    "DELETE FROM pool_account_states WHERE account_id = ?1",
                    [id.as_str()],
                )
                .map_err(storage)?;
            }
            let s = &acc.summary;
            tx.execute(
                "UPDATE pool_accounts SET label = ?2, enabled = ?3, max_concurrency = ?4,
                     soft_limit_requests_5h = ?5, secret_ciphertext = ?6, has_egress_proxy = ?7,
                     updated_at = ?8
                 WHERE id = ?1",
                params![
                    id.as_str(),
                    s.label,
                    s.enabled,
                    s.max_concurrency,
                    s.soft_limit_requests_5h,
                    acc.secret_ciphertext,
                    s.has_egress_proxy,
                    now_ms(),
                ],
            )
            .map_err(storage)?;
            audit::insert(
                &tx,
                Some(&actor),
                "pool.account_updated",
                id.as_str(),
                &serde_json::json!({
                    "label": change.label,
                    "enabled": change.enabled,
                    "max_concurrency": change.max_concurrency,
                    "soft_limit_requests_5h": change.soft_limit_requests_5h,
                    "secret_replaced": change.secret.is_some(),
                }),
            )?;
            let stored = get_account_in(&tx, &id)?;
            tx.commit().map_err(storage)?;
            Ok(stored)
        })
        .await
    }

    /// Removes an account; returns it.
    pub async fn delete_pool_account(
        &self,
        id: &PoolAccountId,
        auth: Authorize,
    ) -> CoreResult<StoredPoolAccount> {
        let id = id.clone();
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let acc = get_account_in(&tx, &id)?;
            pool_for_admin(&tx, auth, &acc.summary.pool_id).map_err(|e| match e {
                CoreError::NotFound(_) => CoreError::NotFound(format!("pool account {id}")),
                other => other,
            })?;
            // Audit first: the space is resolved through the account row.
            audit::insert(
                &tx,
                Some(&actor),
                "pool.account_deleted",
                id.as_str(),
                &serde_json::json!({"pool_id": acc.summary.pool_id, "label": acc.summary.label}),
            )?;
            tx.execute("DELETE FROM pool_accounts WHERE id = ?1", [id.as_str()])
                .map_err(storage)?;
            tx.commit().map_err(storage)?;
            Ok(acc)
        })
        .await
    }

    /// Sets the drain order. `ids` must list every account of the pool exactly once.
    pub async fn reorder_pool_accounts(
        &self,
        pool_id: &PoolId,
        ids: Vec<PoolAccountId>,
        auth: Authorize,
    ) -> CoreResult<()> {
        let pool_id = pool_id.clone();
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            pool_for_admin(&tx, auth, &pool_id)?;
            let mut current: Vec<String> = {
                let mut stmt = tx
                    .prepare("SELECT id FROM pool_accounts WHERE pool_id = ?1")
                    .map_err(storage)?;
                stmt.query_map([pool_id.as_str()], |r| r.get(0))
                    .map_err(storage)?
                    .collect::<Result<_, _>>()
                    .map_err(storage)?
            };
            let mut given: Vec<String> = ids.iter().map(|i| i.0.clone()).collect();
            current.sort();
            given.sort();
            if current != given {
                return Err(CoreError::InvalidInput(
                    "the new order must list every account of the pool exactly once".into(),
                ));
            }
            let now = now_ms();
            for (i, id) in ids.iter().enumerate() {
                tx.execute(
                    "UPDATE pool_accounts SET priority = ?2, updated_at = ?3 WHERE id = ?1",
                    params![id.as_str(), i as i64, now],
                )
                .map_err(storage)?;
            }
            audit::insert(
                &tx,
                Some(&actor),
                "pool.reordered",
                pool_id.as_str(),
                &serde_json::json!({"account_ids": ids}),
            )?;
            tx.commit().map_err(storage)?;
            Ok(())
        })
        .await
    }

    /// Checks that the actor may manage `pool_id` and records `action` about `target`
    /// (a runtime action such as resetting an account's cooldown).
    pub async fn authorize_pool_action(
        &self,
        pool_id: &PoolId,
        auth: Authorize,
        action: &str,
        target: &str,
        detail: serde_json::Value,
    ) -> CoreResult<SubscriptionPool> {
        let (pool_id, action, target) = (pool_id.clone(), action.to_owned(), target.to_owned());
        let actor = auth.actor.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let pool = pool_for_admin(&tx, auth, &pool_id)?;
            audit::insert(&tx, Some(&actor), &action, &target, &detail)?;
            tx.commit().map_err(storage)?;
            Ok(pool)
        })
        .await
    }

    /// Updates an account's encrypted secret ciphertext during runtime OAuth token rotation
    /// (without requiring an interactive admin authorization check).
    pub async fn rotate_pool_account_secret(
        &self,
        id: &PoolAccountId,
        secret_ciphertext: String,
    ) -> CoreResult<()> {
        let id = id.clone();
        self.write(move |conn| {
            conn.execute(
                "UPDATE pool_accounts
                 SET secret_ciphertext = ?2, updated_at = ?3
                 WHERE id = ?1",
                params![id.as_str(), secret_ciphertext, now_ms()],
            )
            .map_err(storage)?;
            Ok(())
        })
        .await
    }

    /// Saves an account's routing state (no audit; called on state transitions). A
    /// state for an account deleted meanwhile is dropped.
    pub async fn save_pool_account_state(&self, st: StoredAccountState) -> CoreResult<()> {
        self.write(move |conn| {
            conn.execute(
                "INSERT INTO pool_account_states (account_id, state, window_used_pct,
                     window_started_at, requests_in_window, last_used_at, updated_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
                 WHERE EXISTS (SELECT 1 FROM pool_accounts WHERE id = ?1)
                 ON CONFLICT(account_id) DO UPDATE SET state = excluded.state,
                     window_used_pct = excluded.window_used_pct,
                     window_started_at = excluded.window_started_at,
                     requests_in_window = excluded.requests_in_window,
                     last_used_at = excluded.last_used_at,
                     updated_at = excluded.updated_at",
                params![
                    st.account_id.as_str(),
                    to_json(&st.state).map_err(storage)?,
                    st.window_used_pct.map(f64::from),
                    st.window_started_at,
                    st.requests_in_window,
                    st.last_used_at,
                    now_ms(),
                ],
            )
            .map_err(storage)?;
            Ok(())
        })
        .await
    }
}
