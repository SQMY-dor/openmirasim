use super::{ApiResult, GatewayState};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use om_core::auth::{Action, Principal};
use om_core::ids::MemberId;
use om_core::team::{
    PostTeamMessage, SaveTeamAssistant, TeamAssistant, TeamMessage, TeamMessagePage, TeamOverview,
    TeamRoom, TeamTask,
};
use serde::{Deserialize, Serialize};

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/team", get(overview))
        .route("/team/changes", get(changes))
        .route("/team/rooms", post(create_channel))
        .route("/team/direct", post(open_direct))
        .route("/team/mira", post(open_mira))
        .route("/team/mira/settings", put(configure_mira))
        .route(
            "/team/rooms/{id}/messages",
            get(messages).post(post_message),
        )
        .route("/team/tasks", get(tasks))
        .route("/team/tasks/{id}", patch(archive_task))
        .route("/team/tasks/{id}/follow-up", post(follow_up))
        .route("/team/assistants", post(create_assistant))
        .route(
            "/team/assistants/{id}",
            put(update_assistant).delete(delete_assistant),
        )
}

async fn overview(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<TeamOverview>> {
    gw.team.ready().await?;
    Ok(Json(gw.team.db().team_overview(&p).await?))
}

#[derive(Deserialize)]
struct ChangesQuery {
    after: Option<u64>,
}

#[derive(Serialize)]
struct Changes {
    seq: u64,
}

async fn changes(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Query(query): Query<ChangesQuery>,
) -> ApiResult<Json<Changes>> {
    Ok(Json(Changes {
        seq: gw.team.changes(&p, query.after).await?,
    }))
}

#[derive(Deserialize)]
struct NewChannel {
    name: String,
}

async fn create_channel(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(request): Json<NewChannel>,
) -> ApiResult<(StatusCode, Json<TeamRoom>)> {
    gw.team.ready().await?;
    let room = gw.team.db().create_team_channel(&p, &request.name).await?;
    gw.team.notify();
    Ok((StatusCode::CREATED, Json(room)))
}

#[derive(Deserialize)]
struct Direct {
    member_id: MemberId,
}

async fn open_direct(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(request): Json<Direct>,
) -> ApiResult<Json<TeamRoom>> {
    gw.team.ready().await?;
    let room = gw.team.db().open_team_direct(&p, request.member_id).await?;
    gw.team.notify();
    Ok(Json(room))
}

#[derive(Deserialize)]
struct MiraRoom {
    assistant_id: Option<String>,
}

async fn open_mira(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(request): Json<MiraRoom>,
) -> ApiResult<Json<TeamRoom>> {
    gw.team.ready().await?;
    let room = gw
        .team
        .db()
        .open_team_mira(&p, request.assistant_id)
        .await?;
    gw.team.notify();
    Ok(Json(room))
}

#[derive(Deserialize)]
struct SetCoordinator {
    coordinator_id: Option<String>,
}

async fn configure_mira(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(request): Json<SetCoordinator>,
) -> ApiResult<Json<TeamOverview>> {
    gw.team.ready().await?;
    gw.team
        .db()
        .set_team_coordinator(&p, request.coordinator_id)
        .await?;
    gw.team.notify();
    Ok(Json(gw.team.db().team_overview(&p).await?))
}

#[derive(Deserialize)]
struct MessageQuery {
    thread_id: Option<String>,
    before: Option<String>,
}

async fn messages(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(query): Query<MessageQuery>,
) -> ApiResult<Json<TeamMessagePage>> {
    gw.team.ready().await?;
    Ok(Json(
        gw.team
            .db()
            .team_messages(&p, &id, query.thread_id, query.before)
            .await?,
    ))
}

async fn post_message(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(request): Json<PostTeamMessage>,
) -> ApiResult<(StatusCode, Json<TeamMessage>)> {
    gw.auth.require(&p, Action::PromptSession)?;
    Ok((
        StatusCode::CREATED,
        Json(gw.team.post(&p, &id, request).await?),
    ))
}

async fn tasks(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Vec<TeamTask>>> {
    gw.team.ready().await?;
    Ok(Json(gw.team.db().team_tasks(&p).await?))
}

#[derive(Deserialize)]
struct FollowUp {
    text: String,
}

async fn follow_up(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(request): Json<FollowUp>,
) -> ApiResult<Json<TeamTask>> {
    Ok(Json(gw.team.follow_up(&p, id, &request.text).await?))
}

#[derive(Deserialize)]
struct ArchiveTask {
    archived: bool,
}

async fn archive_task(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(request): Json<ArchiveTask>,
) -> ApiResult<Json<TeamTask>> {
    gw.team.ready().await?;
    let task = gw
        .team
        .db()
        .archive_team_task(&p, id, request.archived)
        .await?;
    gw.team.notify();
    Ok(Json(task))
}

async fn create_assistant(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(request): Json<SaveTeamAssistant>,
) -> ApiResult<(StatusCode, Json<TeamAssistant>)> {
    Ok((
        StatusCode::CREATED,
        Json(save_assistant(&gw, &p, None, request).await?),
    ))
}

async fn update_assistant(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(request): Json<SaveTeamAssistant>,
) -> ApiResult<Json<TeamAssistant>> {
    Ok(Json(save_assistant(&gw, &p, Some(id), request).await?))
}

async fn save_assistant(
    gw: &GatewayState,
    p: &Principal,
    id: Option<String>,
    request: SaveTeamAssistant,
) -> ApiResult<TeamAssistant> {
    gw.auth.require(p, Action::ManageWorkspaces)?;
    gw.app
        .orchestrator
        .registry()
        .require_for_space(&request.harness_id, &p.space_id)?;
    gw.team.ready().await?;
    let profile = gw.team.db().update_team_assistant(p, id, request).await?;
    gw.team.notify();
    Ok(profile)
}

async fn delete_assistant(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    gw.team.ready().await?;
    gw.team.db().deactivate_team_assistant(&p, id).await?;
    gw.team.notify();
    Ok(StatusCode::NO_CONTENT)
}
