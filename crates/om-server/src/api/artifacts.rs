use super::{ApiResult, GatewayState, HttpApiError, require_workspaces};
use axum::extract::{Extension, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use base64::{Engine, engine::general_purpose::STANDARD};
use om_core::api::{ApiError, ApiErrorCode, ListWorktreeFilesResponse};
use om_core::artifacts::{
    ArtifactPage, ArtifactSummary, ArtifactVersions, MAX_ARTIFACT_BYTES, PublishArtifact,
    PublishArtifactVersion,
};
use om_core::auth::{Action, Principal};
use om_core::ids::SessionId;
use om_core::session::SessionSummary;
use om_core::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};

pub(super) fn routes() -> Router<GatewayState> {
    Router::new()
        .route("/team/artifacts", get(list).post(publish))
        .route("/team/artifacts/sources/{id}", get(source_files))
        .route(
            "/team/artifacts/{id}/versions",
            get(versions).post(republish),
        )
        .route(
            "/team/artifacts/{id}/versions/{version}/content",
            get(content),
        )
}

#[derive(Deserialize, Default)]
struct ListQuery {
    before: Option<String>,
    #[serde(default)]
    q: String,
}

#[derive(Deserialize, Default)]
struct VersionQuery {
    before: Option<u32>,
}

#[derive(Serialize)]
struct ArtifactContent {
    base64: String,
}

async fn list(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<ArtifactPage>> {
    if q.q.chars().count() > 120 {
        return Err(CoreError::InvalidInput("搜索词最多 120 个字".into()).into());
    }
    Ok(Json(
        gw.team
            .db()
            .list_artifacts(p, q.before, q.q.trim().to_owned())
            .await?,
    ))
}

async fn versions(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Query(q): Query<VersionQuery>,
) -> ApiResult<Json<ArtifactVersions>> {
    Ok(Json(gw.team.db().artifact_versions(p, id, q.before).await?))
}

async fn content(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path((id, version)): Path<(String, u32)>,
) -> ApiResult<Json<ArtifactContent>> {
    let bytes = gw.team.db().artifact_content(p, id, version).await?;
    Ok(Json(ArtifactContent {
        base64: STANDARD.encode(bytes),
    }))
}

async fn controller(gw: &GatewayState, p: &Principal, id: &SessionId) -> ApiResult<SessionSummary> {
    gw.auth.require(p, Action::PromptSession)?;
    let db = gw.team.db();
    let session = db.visible_session(id, p).await.map_err(|e| match e {
        CoreError::NotFound(_) => CoreError::NotFound("来源会话".into()),
        other => other,
    })?;
    db.require_session_control(id, &p.member_id).await?;
    Ok(session)
}

fn eligible_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 1024
        && !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path.split('/').all(|part| {
            let name = part.to_ascii_lowercase();
            !part.is_empty()
                && !part.starts_with('.')
                && !matches!(
                    name.as_str(),
                    "credentials"
                        | "credentials.json"
                        | "auth.json"
                        | "id_rsa"
                        | "id_ed25519"
                        | "id_ecdsa"
                        | "id_dsa"
                )
                && ![".pem", ".key", ".p12", ".pfx"]
                    .iter()
                    .any(|suffix| name.ends_with(suffix))
        })
}

fn contains_protected(text: &str, protected: &[&str]) -> bool {
    protected
        .iter()
        .any(|value| !value.is_empty() && text.contains(value))
        || text.contains("PRIVATE KEY-----")
        || [
            om_core::auth::TOKEN_PREFIX,
            om_core::agent_shares::AGENT_SHARE_PREFIX,
            crate::proxy::SESSION_TOKEN_PREFIX,
            "omi_",
            "omj_",
        ]
        .into_iter()
        .any(|prefix| {
            text.match_indices(prefix).any(|(i, _)| {
                let start = i + prefix.len();
                text.as_bytes()
                    .get(start..start + 64)
                    .is_some_and(|tail| tail.iter().all(u8::is_ascii_hexdigit))
            })
        })
}

async fn source_files(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<Json<ListWorktreeFilesResponse>> {
    let sid = SessionId(id);
    controller(&gw, &p, &sid).await?;
    let manager = require_workspaces(&gw)?;
    let files = manager
        .list_files(&sid)
        .await
        .map_err(|_| CoreError::NotFound("无法列出此会话的工作区文件".into()))?;
    let entries = files
        .into_iter()
        .filter(|entry| {
            entry.size <= u64::from(MAX_ARTIFACT_BYTES)
                && eligible_path(&entry.path)
                && !contains_protected(&entry.path, &[&gw.app.config.auth_token])
        })
        .take(500)
        .collect();
    Ok(Json(ListWorktreeFilesResponse { entries }))
}

fn normalize(source: &mut PublishArtifact) -> CoreResult<()> {
    if !eligible_path(&source.path) {
        return Err(CoreError::InvalidInput(
            "请选择工作区内的普通文件，使用相对路径并避开隐藏文件和凭据文件".into(),
        ));
    }
    let filename = source.path.rsplit('/').next().unwrap_or_default();
    let title = source
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| filename.chars().take(120).collect());
    source.notes = source.notes.trim().to_owned();
    if title.chars().count() > 120
        || title.chars().any(char::is_control)
        || source.notes.chars().count() > 1200
        || source.labels.len() > 8
    {
        return Err(CoreError::InvalidInput(
            "标题最多 120 个字，说明最多 1200 个字，标签最多 8 个".into(),
        ));
    }
    source.title = Some(title);
    let mut labels = Vec::new();
    for raw in &source.labels {
        let label = raw.trim();
        if label.is_empty() || label.chars().count() > 24 || label.chars().any(char::is_control) {
            return Err(CoreError::InvalidInput("每个标签需要 1 到 24 个字".into()));
        }
        if !labels.iter().any(|seen| seen == label) {
            labels.push(label.to_owned());
        }
    }
    source.labels = labels;
    Ok(())
}

fn media_type(bytes: &[u8], path: &str) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF89a") || bytes.starts_with(b"GIF87a") {
        return "image/gif";
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    if bytes.starts_with(b"%PDF-") {
        return "application/pdf";
    }
    if std::str::from_utf8(bytes).is_ok_and(|text| {
        text.chars()
            .all(|c| !c.is_control() || matches!(c, '\n' | '\t' | '\r'))
    }) {
        if path.to_ascii_lowercase().ends_with(".md") {
            return "text/markdown";
        }
        return "text/plain";
    }
    "application/octet-stream"
}

fn conflict() -> HttpApiError {
    HttpApiError(ApiError {
        code: ApiErrorCode::Conflict,
        message: "此文件已发布或已有更新。请刷新产物库，从最新版本继续。".into(),
    })
}

async fn publish(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Json(body): Json<PublishArtifact>,
) -> ApiResult<(StatusCode, Json<ArtifactSummary>)> {
    snapshot(gw, p, body, None).await
}

async fn republish(
    State(gw): State<GatewayState>,
    Extension(p): Extension<Principal>,
    Path(id): Path<String>,
    Json(body): Json<PublishArtifactVersion>,
) -> ApiResult<(StatusCode, Json<ArtifactSummary>)> {
    gw.auth.require(&p, Action::PromptSession)?;
    let artifact = gw.team.db().artifact(p.clone(), id.clone()).await?;
    let source = PublishArtifact {
        session_id: artifact.session_id,
        path: artifact.path,
        title: Some(artifact.title),
        notes: body.notes,
        labels: body.labels,
    };
    snapshot(gw, p, source, Some((id, body.base_version))).await
}

async fn snapshot(
    gw: GatewayState,
    p: Principal,
    mut source: PublishArtifact,
    base: Option<(String, u32)>,
) -> ApiResult<(StatusCode, Json<ArtifactSummary>)> {
    let session = controller(&gw, &p, &source.session_id).await?;
    normalize(&mut source)?;
    let manager = require_workspaces(&gw)?;
    let bytes = manager
        .read_file_limited(
            &source.session_id,
            &source.path,
            u64::from(MAX_ARTIFACT_BYTES),
        )
        .await
        .map_err(|e| match e {
            CoreError::NotFound(_) => CoreError::NotFound("找不到来源文件或工作区".into()),
            CoreError::InvalidInput(_) => CoreError::InvalidInput(
                "来源须是工作区内的普通文件，且大小在服务器限制和 1 MiB 以内".into(),
            ),
            _ => CoreError::Workspace("读取来源文件失败".into()),
        })?;
    let repo = match session.config.workspace_id.as_ref() {
        Some(id) => manager.get(id).await?.repo_path,
        None => String::new(),
    };
    let cwd = session.config.cwd.as_str();
    let protected = [
        gw.app.config.auth_token.as_str(),
        manager.root().to_str().unwrap_or(""),
        if cwd.len() > 1 { cwd } else { "" },
        repo.as_str(),
    ];
    if std::iter::once(source.path.as_str())
        .chain(source.title.as_deref())
        .chain(std::iter::once(source.notes.as_str()))
        .chain(source.labels.iter().map(String::as_str))
        .any(|value| contains_protected(value, &protected))
        || contains_protected(&String::from_utf8_lossy(&bytes), &protected)
    {
        return Err(CoreError::InvalidInput(
            "文件或说明中含有服务器凭据或本机路径，请清理后再发布".into(),
        )
        .into());
    }
    let kind = media_type(&bytes, &source.path);
    let saved = gw
        .team
        .db()
        .publish_artifact(p, source, base, kind, bytes)
        .await?
        .ok_or_else(conflict)?;
    gw.team.notify();
    Ok((StatusCode::CREATED, Json(saved)))
}
