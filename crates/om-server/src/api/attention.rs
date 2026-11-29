use super::{ApiResult, GatewayState};
use axum::extract::{Extension, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use om_core::CoreError;
use om_core::attention::{
    AttentionCounts, AttentionCursor, AttentionFilter, AttentionPage, SetAttentionReceipt,
};
use om_core::auth::Principal;
use serde::Deserialize;

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/team/attention", get(list))
        .route("/team/attention/counts", get(counts))
        .route("/team/attention/receipt", put(receipt))
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    filter: AttentionFilter,
    before_at: Option<i64>,
    before_id: Option<String>,
    limit: Option<u32>,
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<AttentionPage>> {
    let before = match (q.before_at, q.before_id) {
        (Some(at), Some(id)) => Some(AttentionCursor { at, id }),
        (None, None) => None,
        _ => return Err(CoreError::InvalidInput("待处理分页参数不完整".into()).into()),
    };
    Ok(Json(
        gw.team
            .db()
            .attention_page(&p, q.filter, before, q.limit.unwrap_or(30))
            .await?,
    ))
}

async fn counts(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<AttentionCounts>> {
    Ok(Json(gw.team.db().attention_counts(&p).await?))
}

async fn receipt(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<SetAttentionReceipt>,
) -> ApiResult<StatusCode> {
    if gw.team.db().set_attention_receipt(&p, req).await? {
        gw.team.notify();
    }
    Ok(StatusCode::NO_CONTENT)
}
