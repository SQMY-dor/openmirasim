use super::{ApiResult, GatewayState, HttpApiError};
use crate::db::Db;
use axum::extract::{Extension, Path, Query, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use om_core::CoreError;
use om_core::auth::Principal;
use om_core::credits::{
    AddCreditBatch, CreditBatchReceipt, CreditCall, CreditPool, MemberCredits, SetCreditCap,
};
use om_core::ids::MemberId;
use serde::Deserialize;

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/model-credits", get(pool))
        .route("/model-credits/batches", post(add_batch))
        .route("/model-credits/calls", get(calls))
        .route(
            "/model-credits/members/{id}/cap",
            put(set_cap).delete(clear_cap),
        )
}

fn credit_db(gw: &GatewayState) -> Result<&Db, HttpApiError> {
    if gw
        .app
        .orchestrator
        .key_proxy()
        .is_some_and(|proxy| proxy.has_credit_pool())
    {
        Ok(gw.app.orchestrator.db())
    } else {
        Err(CoreError::NotFound("shared model credit is not configured".into()).into())
    }
}

async fn pool(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
) -> ApiResult<Json<CreditPool>> {
    Ok(Json(credit_db(&gw)?.credit_pool(principal).await?))
}

async fn add_batch(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Json(batch): Json<AddCreditBatch>,
) -> ApiResult<Json<CreditBatchReceipt>> {
    Ok(Json(
        credit_db(&gw)?.add_credit_batch(principal, batch).await?,
    ))
}

#[derive(Deserialize)]
struct CallQuery {
    limit: Option<u32>,
}

async fn calls(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<CallQuery>,
) -> ApiResult<Json<Vec<CreditCall>>> {
    let limit = query.limit.unwrap_or(25).clamp(1, 100);
    Ok(Json(
        credit_db(&gw)?.list_credit_calls(principal, limit).await?,
    ))
}

async fn set_cap(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(cap): Json<SetCreditCap>,
) -> ApiResult<Json<MemberCredits>> {
    Ok(Json(
        credit_db(&gw)?
            .set_credit_cap(principal, MemberId::from(id), Some(cap.units))
            .await?,
    ))
}

async fn clear_cap(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<MemberCredits>> {
    Ok(Json(
        credit_db(&gw)?
            .set_credit_cap(principal, MemberId::from(id), None)
            .await?,
    ))
}
