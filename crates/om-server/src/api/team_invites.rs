//! Moderator endpoints and the two unauthenticated, secret-bearing admission endpoints.

use super::{ApiResult, GatewayState};
use axum::extract::{DefaultBodyLimit, Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use om_core::auth::{Action, Principal};
use om_core::team_invites::{
    ClaimTeamJoin, CreateTeamInvite, DecideTeamJoin, IssuedTeamInvite, SubmitTeamJoin, TeamInvites,
    TeamJoinClaim, TeamJoinReceipt, TeamJoinRequest,
};

pub(super) fn authenticated() -> Router<GatewayState> {
    Router::new()
        .route("/team/invites", get(list).post(create))
        .route("/team/invites/{id}", delete(revoke))
        .route("/team/join-requests/{id}/decide", post(decide))
}

pub(super) fn public() -> Router<GatewayState> {
    Router::new()
        .route("/team/join", post(join))
        .route("/team/join/claim", post(claim))
        .layer(DefaultBodyLimit::max(4096))
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<TeamInvites>> {
    Ok(Json(gw.app.orchestrator.db().team_invites(p).await?))
}

async fn create(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(create): Json<CreateTeamInvite>,
) -> ApiResult<(StatusCode, Json<IssuedTeamInvite>)> {
    gw.auth.require(&p, Action::ManageMembers)?;
    let issued = gw
        .app
        .orchestrator
        .db()
        .create_team_invite(p, create)
        .await?;
    Ok((StatusCode::CREATED, Json(issued)))
}

async fn revoke(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    gw.auth.require(&p, Action::ManageMembers)?;
    gw.app.orchestrator.db().revoke_team_invite(p, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn decide(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(decision): Json<DecideTeamJoin>,
) -> ApiResult<Json<TeamJoinRequest>> {
    gw.auth.require(&p, Action::ManageMembers)?;
    Ok(Json(
        gw.app
            .orchestrator
            .db()
            .decide_team_join(p, id, decision.approve)
            .await?,
    ))
}

async fn join(
    State(gw): State<GatewayState>,
    Json(submission): Json<SubmitTeamJoin>,
) -> ApiResult<Json<TeamJoinReceipt>> {
    Ok(Json(
        gw.app
            .orchestrator
            .db()
            .submit_team_join(submission)
            .await?,
    ))
}

async fn claim(
    State(gw): State<GatewayState>,
    Json(claim): Json<ClaimTeamJoin>,
) -> ApiResult<Json<TeamJoinClaim>> {
    Ok(Json(gw.app.orchestrator.db().claim_team_join(claim).await?))
}
