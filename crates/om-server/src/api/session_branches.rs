use super::{ApiResult, GatewayState};
use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use om_core::CoreError;
use om_core::auth::{Action, Principal};
use om_core::ids::SessionId;
use om_core::session::SessionSummary;
use om_core::session_branches::{CreateSessionBranch, SessionBranches};

pub(super) fn routes() -> Router<GatewayState> {
    Router::new().route("/sessions/{id}/branches", get(list).post(create))
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<SessionBranches>> {
    gw.auth.require(&p, Action::ViewSessions)?;
    Ok(Json(
        gw.app
            .orchestrator
            .db()
            .visible_branches(SessionId(id), p)
            .await?,
    ))
}

async fn create(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<CreateSessionBranch>,
) -> ApiResult<(StatusCode, Json<SessionSummary>)> {
    gw.auth.require(&p, Action::CreateSession)?;
    gw.auth.require(&p, Action::PromptSession)?;
    // Dropping an HTTP connection must not interrupt checkout binding or actor startup.
    let orch = gw.app.orchestrator.clone();
    let child = tokio::spawn(async move { orch.create_branch(SessionId(id), p, req).await })
        .await
        .map_err(|e| CoreError::Storage(format!("branch creation interrupted: {e}")))??;
    Ok((StatusCode::CREATED, Json(child)))
}
