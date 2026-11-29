use super::{ApiResult, GatewayState};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use om_core::auth::Principal;
use om_core::ids::SessionId;
use om_core::issues::{DelegateSpaceIssue, IssuePage, NewSpaceIssue, SpaceIssue, UpdateSpaceIssue};
use serde::Deserialize;

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/team/issues", get(list).post(create))
        .route("/team/issues/source-sessions", get(source_sessions))
        .route("/team/issues/{number}", get(detail).patch(update))
        .route("/team/issues/{number}/delegate", post(delegate))
}

#[derive(Deserialize)]
struct ListQuery {
    #[serde(default)]
    mine: bool,
    before: Option<u32>,
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<IssuePage>> {
    Ok(Json(gw.team.db().list_issues(&p, q.mine, q.before).await?))
}

async fn source_sessions(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Vec<SessionId>>> {
    Ok(Json(gw.team.db().issue_source_sessions(&p).await?))
}

async fn detail(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(number): Path<u32>,
) -> ApiResult<Json<SpaceIssue>> {
    gw.team.ready().await?;
    Ok(Json(gw.team.db().space_issue(&p, number).await?))
}

async fn create(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(req): Json<NewSpaceIssue>,
) -> ApiResult<(StatusCode, Json<SpaceIssue>)> {
    let issue = gw.team.db().create_issue(&p, req).await?;
    gw.team.notify();
    Ok((StatusCode::CREATED, Json(issue)))
}

async fn update(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(number): Path<u32>,
    Json(req): Json<UpdateSpaceIssue>,
) -> ApiResult<Json<SpaceIssue>> {
    let issue = gw.team.db().update_issue(&p, number, req).await?;
    gw.team.notify();
    Ok(Json(issue))
}

async fn delegate(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(number): Path<u32>,
    Json(req): Json<DelegateSpaceIssue>,
) -> ApiResult<Json<SpaceIssue>> {
    gw.team.ready().await?;
    let (issue, start) = gw.team.db().delegate_issue(&p, number, req).await?;
    if let Some(message_id) = start {
        gw.team.notify();
        gw.team.kick_bot(message_id);
    }
    Ok(Json(issue))
}
