use super::{ApiResult, GatewayState};
use axum::extract::{Extension, Query, State};
use axum::routing::get;
use axum::{Json, Router};
use om_core::auth::{Action, Principal};
use om_core::usage_dashboard::{UsageAccount, UsageDashboard, UsageFilter};
use std::collections::BTreeMap;

pub(super) fn routes() -> Router<GatewayState> {
    Router::new().route("/team/usage", get(dashboard))
}

async fn dashboard(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Query(filter): Query<UsageFilter>,
) -> ApiResult<Json<UsageDashboard>> {
    let db = gw.app.orchestrator.db();
    let report = db
        .usage_report(principal.clone(), filter, om_core::now_ms())
        .await?;
    let pool = db.credit_pool(principal.clone()).await?;
    let proxy = gw.app.orchestrator.key_proxy();
    let metering_enabled = proxy.is_some_and(|proxy| proxy.has_credit_pool());
    let can_view_members = principal.can(Action::ViewAudit);
    let accounts = if let Some(credits) = pool.members {
        let people: BTreeMap<_, _> = gw
            .auth
            .list_members(&principal)
            .await?
            .into_iter()
            .map(|person| (person.id.clone(), person))
            .collect();
        credits
            .into_iter()
            .filter_map(|account| {
                let person = people.get(&account.member_id)?;
                Some(UsageAccount {
                    member_id: account.member_id,
                    display_name: person.display_name.clone(),
                    cap: account.cap,
                    committed: account.committed,
                    can_set_cap: metering_enabled
                        && person.is_active()
                        && principal.role.can_manage(person.role),
                })
            })
            .collect()
    } else {
        vec![UsageAccount {
            member_id: principal.member_id,
            display_name: principal.display_name,
            cap: pool.me.cap,
            committed: pool.me.committed,
            can_set_cap: false,
        }]
    };
    let as_of = om_core::now_ms();
    Ok(Json(UsageDashboard {
        as_of,
        metering_enabled,
        can_view_members,
        available: pool.available,
        debt: pool.debt,
        accounts,
        report,
        providers: proxy
            .map(|proxy| proxy.plan_status(as_of))
            .unwrap_or_default(),
    }))
}
