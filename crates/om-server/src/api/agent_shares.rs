use super::auth::extract_bearer_token;
use super::{ApiResult, GatewayState, HttpApiError};
use crate::db::agent_shares::AgentShareGrant;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use om_core::CoreError;
use om_core::agent_shares::{
    AgentShare, CreateAgentShare, IssuedAgentShare, MAX_AGENT_PROMPT_CHARS, SharedAgentEvents,
    SharedAgentInfo, SharedAgentPrompt, SharedAgentSession, SharedAgentTurn,
};
use om_core::api::{ApiError, ApiErrorCode};
use om_core::auth::Principal;
use om_core::content::{ContentBlock, Prompt};
use om_core::event::{EventPayload, SessionEvent};
use om_core::ids::SessionId;
use serde::Deserialize;

pub(super) fn authenticated() -> Router<GatewayState> {
    Router::new()
        .route("/team/agent-shares", get(list).post(issue))
        .route("/team/agent-shares/{id}", delete(revoke))
}

pub(super) fn external() -> Router<GatewayState> {
    Router::new()
        .route("/agent-share", get(info))
        .route("/agent-share/sessions", post(open))
        .route("/agent-share/sessions/{id}", get(session))
        .route("/agent-share/sessions/{id}/prompts", post(prompt))
        .route("/agent-share/sessions/{id}/events", get(events))
        .route("/agent-share/sessions/{id}/cancel", post(cancel))
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
) -> ApiResult<Json<Vec<AgentShare>>> {
    Ok(Json(gw.team.db().agent_shares(p).await?))
}

async fn issue(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(request): Json<CreateAgentShare>,
) -> ApiResult<(StatusCode, Json<IssuedAgentShare>)> {
    let profile = gw
        .team
        .db()
        .agent_share_profile(&p, &request.assistant_id)
        .await?;
    gw.app
        .orchestrator
        .require_shareable_harness(&profile.harness_id, &p.space_id)?;
    let issued = gw.team.db().issue_agent_share(p, request, profile).await?;
    Ok((StatusCode::CREATED, Json(issued)))
}

async fn revoke(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let sessions = gw.team.db().revoke_agent_share(p, id).await?;
    for id in sessions {
        // The delegate has already lost access. Stop its active harness and revoke
        // its per-session model grant, including a turn waiting on an approval.
        if gw.app.orchestrator.is_session_live(&id) {
            gw.app.orchestrator.close_session(&id).await?;
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn grant(
    gw: &GatewayState,
    headers: &HeaderMap,
    session: Option<&SessionId>,
) -> ApiResult<AgentShareGrant> {
    let token = extract_bearer_token(headers)
        .ok_or_else(|| CoreError::Unauthenticated("agent share unavailable".into()))?;
    let grant = gw.team.db().agent_share_grant(token, session).await?;
    gw.app
        .orchestrator
        .require_shareable_harness(&grant.assistant.harness_id, &grant.space)
        .map_err(guest_runtime_error)?;
    Ok(grant)
}

/// Harness and workspace errors may mention private names, provider details and paths.
fn guest_runtime_error(err: CoreError) -> HttpApiError {
    let ApiError { code, .. } = ApiError::from(&err);
    let message = match code {
        ApiErrorCode::Unauthorized | ApiErrorCode::Forbidden => "agent share unavailable",
        ApiErrorCode::NotFound => "shared agent or session unavailable",
        ApiErrorCode::Conflict => "the session is not ready for this action",
        ApiErrorCode::LimitExceeded => "agent share session limit reached",
        ApiErrorCode::Unsupported => "the host does not support this shared agent",
        ApiErrorCode::InvalidInput => "the shared agent cannot perform this action",
        ApiErrorCode::Internal => {
            tracing::error!(error = %err, "shared agent runtime failed");
            "shared agent runtime failed"
        }
    };
    HttpApiError(ApiError {
        code,
        message: message.to_owned(),
    })
}

async fn info(
    State(gw): State<GatewayState>,
    headers: HeaderMap,
) -> ApiResult<Json<SharedAgentInfo>> {
    let share = grant(&gw, &headers, None).await?.share;
    Ok(Json(SharedAgentInfo {
        name: share.name,
        assistant_id: share.assistant_id,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Empty {}

async fn open(
    State(gw): State<GatewayState>,
    headers: HeaderMap,
    Json(_): Json<Empty>,
) -> ApiResult<(StatusCode, Json<SharedAgentSession>)> {
    let delegate = grant(&gw, &headers, None).await?;
    let orch = &gw.app.orchestrator;
    let s = orch
        .create_agent_share_session(delegate)
        .await
        .map_err(guest_runtime_error)?;
    // Revocation could race the time between the committed binding and actor startup.
    if let Err(e) = grant(&gw, &headers, Some(&s.id)).await {
        orch.close_session(&s.id)
            .await
            .map_err(guest_runtime_error)?;
        return Err(e);
    }
    Ok((
        StatusCode::CREATED,
        Json(SharedAgentSession {
            id: s.id,
            status: s.status,
        }),
    ))
}

async fn session(
    State(gw): State<GatewayState>,
    headers: HeaderMap,
    Path(id): Path<SessionId>,
) -> ApiResult<Json<SharedAgentSession>> {
    grant(&gw, &headers, Some(&id)).await?;
    let s = gw.app.orchestrator.db().get_session(&id).await?;
    Ok(Json(SharedAgentSession {
        id,
        status: s.status,
    }))
}

async fn prompt(
    State(gw): State<GatewayState>,
    headers: HeaderMap,
    Path(id): Path<SessionId>,
    Json(request): Json<SharedAgentPrompt>,
) -> ApiResult<Json<SharedAgentTurn>> {
    let delegate = grant(&gw, &headers, Some(&id)).await?;
    if request.text.trim().is_empty()
        || request
            .text
            .chars()
            .take(MAX_AGENT_PROMPT_CHARS + 1)
            .count()
            > MAX_AGENT_PROMPT_CHARS
    {
        return Err(CoreError::InvalidInput(format!(
            "prompt must contain 1 to {MAX_AGENT_PROMPT_CHARS} characters"
        ))
        .into());
    }
    let text = if delegate.assistant.instructions.is_empty() {
        request.text
    } else {
        format!(
            "助手职责与工作约定\n{}\n\n本次工作\n{}",
            delegate.assistant.instructions, request.text
        )
    };
    let turn_id = gw
        .app
        .orchestrator
        .submit_prompt(&id, Some(delegate.share.created_by), Prompt::text(text))
        .await
        .map_err(guest_runtime_error)?;
    Ok(Json(SharedAgentTurn { turn_id }))
}

async fn cancel(
    State(gw): State<GatewayState>,
    headers: HeaderMap,
    Path(id): Path<SessionId>,
) -> ApiResult<StatusCode> {
    grant(&gw, &headers, Some(&id)).await?;
    gw.app
        .orchestrator
        .cancel_turn(&id)
        .await
        .map_err(guest_runtime_error)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EventQuery {
    #[serde(default)]
    after_seq: u64,
    limit: Option<u32>,
}

async fn events(
    State(gw): State<GatewayState>,
    headers: HeaderMap,
    Path(id): Path<SessionId>,
    Query(q): Query<EventQuery>,
) -> ApiResult<Json<SharedAgentEvents>> {
    let delegate = grant(&gw, &headers, Some(&id)).await?;
    let limit = q.limit.unwrap_or(64);
    if !(1..=256).contains(&limit) {
        return Err(CoreError::InvalidInput("event limit must be 1 to 256".into()).into());
    }
    let orch = &gw.app.orchestrator;
    let session = orch.db().get_session(&id).await?;
    let page = orch.db().list_events(&id, q.after_seq, limit).await?;
    let next_seq = page.events.last().map_or(q.after_seq, |e| e.seq);
    let root = orch
        .workspaces()
        .and_then(|m| m.root().to_str())
        .unwrap_or("");
    let protected = [
        (session.config.cwd.as_str(), "[workspace]"),
        (root, "[server]"),
        (
            delegate.assistant.instructions.as_str(),
            "[assistant instructions]",
        ),
        (gw.app.config.auth_token.as_str(), "[credential]"),
    ];
    let events = page
        .events
        .into_iter()
        .filter_map(|event| public_event(event, &protected))
        .collect();
    Ok(Json(SharedAgentEvents {
        events,
        next_seq,
        has_more: page.has_more,
    }))
}

fn public_event(mut event: SessionEvent, protected: &[(&str, &str)]) -> Option<SessionEvent> {
    match &mut event.payload {
        EventPayload::AgentMessageChunk {
            content: ContentBlock::Text { text },
            ..
        } => {
            for &(private, replacement) in protected {
                if !private.is_empty() && text.contains(private) {
                    *text = text.replace(private, replacement);
                }
            }
            for prefix in [
                om_core::auth::TOKEN_PREFIX,
                om_core::agent_shares::AGENT_SHARE_PREFIX,
                crate::proxy::SESSION_TOKEN_PREFIX,
                "omi_",
                "omj_",
            ] {
                redact_token(text, prefix);
            }
        }
        EventPayload::TurnEnded { error, .. } => *error = None,
        EventPayload::StatusChanged { .. } => {}
        _ => return None,
    }
    Some(event)
}

fn redact_token(text: &mut String, prefix: &str) {
    let mut from = 0;
    while let Some(index) = text[from..].find(prefix) {
        let start = from + index;
        from = start + prefix.len();
        if text
            .as_bytes()
            .get(from..from + 64)
            .is_some_and(|suffix| suffix.iter().all(u8::is_ascii_hexdigit))
        {
            text.replace_range(start..from + 64, "[credential]");
            from = start + "[credential]".len();
        }
    }
}
