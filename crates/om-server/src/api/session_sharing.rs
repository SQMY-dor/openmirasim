use super::{ApiResult, GatewayState};
use crate::db::session_sharing::AccessChange;
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use om_core::auth::{Action, Principal};
use om_core::ids::{MemberId, SessionId};
use om_core::session::SessionSummary;
use om_core::session_sharing::{
    CreateTeamSession, DecideSessionControl, ScopedSessionAccess, SessionAccess, SetSessionSharing,
};

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/team/sessions", post(create))
        .route("/sessions/{id}/access", get(access).patch(share))
        .route("/sessions/{id}/access/requests", post(request))
        .route("/sessions/{id}/access/requests/{member_id}", patch(decide))
}

async fn create(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(body): Json<CreateTeamSession>,
) -> ApiResult<(StatusCode, Json<SessionSummary>)> {
    gw.auth.require(&p, Action::CreateSession)?;
    let session = gw
        .app
        .orchestrator
        .create_scoped_session(
            p.space_id,
            body.config,
            p.member_id,
            ScopedSessionAccess {
                shared: body.shared,
                ..Default::default()
            },
        )
        .await?;
    Ok((StatusCode::CREATED, Json(session)))
}

async fn access(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionAccess>> {
    Ok(Json(
        gw.app
            .orchestrator
            .db()
            .session_access(&SessionId(id), &p)
            .await?,
    ))
}

async fn share(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<SetSessionSharing>,
) -> ApiResult<Json<SessionAccess>> {
    change(gw, p, id, AccessChange::Share(body.shared)).await
}

async fn request(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionAccess>> {
    change(gw, p, id, AccessChange::Request).await
}

async fn decide(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path((id, member)): Path<(String, String)>,
    Json(body): Json<DecideSessionControl>,
) -> ApiResult<Json<SessionAccess>> {
    change(
        gw,
        p,
        id,
        AccessChange::Decide(MemberId(member), body.granted),
    )
    .await
}

async fn change(
    gw: GatewayState,
    p: Principal,
    id: String,
    edit: AccessChange,
) -> ApiResult<Json<SessionAccess>> {
    let space = p.space_id.clone();
    let access = gw
        .app
        .orchestrator
        .db()
        .change_session_access(SessionId(id), p, edit)
        .await?;
    gw.team.touch_space(&space).await?;
    Ok(Json(access))
}
