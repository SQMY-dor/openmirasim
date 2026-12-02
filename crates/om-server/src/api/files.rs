//! HTTP endpoints for Quick File Transfer (`空间快传`, `/api/v1/team/files`).

use super::{ApiResult, GatewayState};
use crate::db::Db;
use crate::db::files::{NewTeamFile, TeamFileRecord};
use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
#[cfg(test)]
use bytes::Bytes;
use futures::StreamExt;
use om_core::auth::{Action, Principal};
use om_core::ids::SessionId;
use om_core::{CoreError, CoreResult, now_ms};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Component, Path as FsPath, PathBuf};
use tempfile::{NamedTempFile, TempPath};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::io::ReaderStream;

/// Hard maximum size for a single quick-transfer upload (50 MiB).
pub(crate) const MAX_TRANSFER_FILE_BYTES: usize = 50 * 1024 * 1024;
/// Maximum file size eligible for `Content-Disposition: inline` preview (10 MiB).
pub(crate) const MAX_INLINE_PREVIEW_BYTES: u64 = 10 * 1024 * 1024;

const MAX_FILENAME_CHARS: usize = 180;
const MAX_EXTENSION_CHARS: usize = 20;
const MAX_NOTE_CHARS: usize = 500;
const MAX_QUERY_CHARS: usize = 120;
const MAX_TTL_SECS: u64 = 365 * 24 * 60 * 60;
const MAX_TARGET_DIR_BYTES: usize = 256;
const MAX_TARGET_DIR_DEPTH: usize = 8;
const DEFAULT_UPLOAD_SUBDIR: &str = ".om-uploads";
const EXPIRED_PRUNE_BATCH: u32 = 32;

pub(super) fn router() -> Router<GatewayState> {
    Router::new()
        .route(
            "/team/files",
            get(list_files)
                .post(upload_file)
                .layer(DefaultBodyLimit::max(MAX_TRANSFER_FILE_BYTES)),
        )
        .route("/team/files/{id}/download", get(download_file))
        .route("/team/files/{id}", delete(delete_file))
        .route("/team/files/{id}/drop-to-session", post(drop_to_session))
}

#[derive(Debug, Default, Deserialize)]
struct ListFilesQuery {
    room_id: Option<String>,
    session_id: Option<String>,
    q: Option<String>,
}

#[derive(Debug, Serialize)]
struct ListFilesResponse {
    files: Vec<TeamFileRecord>,
}

#[derive(Debug, Default, Deserialize)]
struct UploadFileQuery {
    room_id: Option<String>,
    session_id: Option<String>,
    note: Option<String>,
    ttl_secs: Option<u64>,
    filename: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct DownloadQuery {
    inline: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DropToSessionRequest {
    session_id: SessionId,
    #[serde(default)]
    target_dir: Option<String>,
}

#[derive(Debug, Serialize)]
struct DropToSessionResponse {
    session_id: SessionId,
    relative_path: String,
    size_bytes: u64,
}

fn non_empty_trimmed(raw: Option<String>) -> Option<String> {
    raw.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn files_root_for_db(db_path: &FsPath) -> PathBuf {
    let is_memory = db_path == FsPath::new(":memory:")
        || db_path.file_name().is_some_and(|name| name == ":memory:");
    if !is_memory
        && let Some(parent) = db_path.parent()
        && !parent.as_os_str().is_empty()
    {
        return parent.join("files");
    }
    std::env::temp_dir().join("openmirasim-files")
}

fn safe_path_component(value: &str) -> CoreResult<&str> {
    let valid = !value.is_empty()
        && value.len() <= 128
        && value != "."
        && value != ".."
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    if valid {
        Ok(value)
    } else {
        Err(CoreError::InvalidInput("unsafe path identifier".into()))
    }
}

fn ensure_private_dir(path: &FsPath) -> std::io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_lower(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Sanitizes an untrusted filename for storage metadata, headers, and worktree drops.
///
/// Strips path separators (`/`, `\`), NUL/control characters, and leading dots; collapses
/// whitespace runs; caps length at 180 characters; and falls back to `"unnamed.bin"`.
pub(crate) fn sanitize_filename(raw: &str) -> String {
    let leaf = raw
        .rsplit(['/', '\\'])
        .find(|seg| !seg.is_empty())
        .unwrap_or("");
    let mut collapsed = String::with_capacity(leaf.len().min(MAX_FILENAME_CHARS));
    let mut prev_space = false;
    for ch in leaf.chars() {
        if ch.is_control() {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
            continue;
        }
        prev_space = false;
        collapsed.push(ch);
    }
    let trimmed = collapsed
        .trim()
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return "unnamed.bin".to_owned();
    }
    let count = trimmed.chars().count();
    let capped = if count <= MAX_FILENAME_CHARS {
        trimmed.to_owned()
    } else if let Some((stem, ext)) = trimmed.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.chars().count() <= MAX_EXTENSION_CHARS
    {
        let keep_stem = MAX_FILENAME_CHARS.saturating_sub(ext.chars().count() + 1);
        let prefix: String = stem.chars().take(keep_stem).collect();
        let prefix = prefix.trim_end_matches(['.', ' ']);
        if prefix.is_empty() {
            trimmed.chars().take(MAX_FILENAME_CHARS).collect()
        } else {
            format!("{prefix}.{ext}")
        }
    } else {
        trimmed.chars().take(MAX_FILENAME_CHARS).collect()
    };
    let final_name = capped
        .trim()
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    if final_name.is_empty() {
        "unnamed.bin".to_owned()
    } else {
        final_name.to_owned()
    }
}

/// Returns `true` ONLY for MIME types safe to render inline without stored-XSS risk.
///
/// Explicitly excludes active content such as `text/html` and `image/svg+xml`.
pub(crate) fn is_safe_inline_mime(content_type: &str) -> bool {
    let essence = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        essence.as_str(),
        "image/png" | "image/jpeg" | "image/webp" | "image/gif" | "text/plain" | "application/json"
    )
}

fn normalize_content_type(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "application/octet-stream".to_owned();
    };
    let essence = raw
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let Some((ty, sub)) = essence.split_once('/') else {
        return "application/octet-stream".to_owned();
    };
    let valid_token = |part: &str| {
        !part.is_empty()
            && part.len() <= 60
            && part.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(
                        b,
                        b'!' | b'#' | b'$' | b'&' | b'^' | b'_' | b'.' | b'+' | b'-'
                    )
            })
    };
    if valid_token(ty) && valid_token(sub) {
        format!("{ty}/{sub}")
    } else {
        "application/octet-stream".to_owned()
    }
}

fn content_disposition_header(filename: &str, inline: bool) -> String {
    use std::fmt::Write as _;
    let mode = if inline { "inline" } else { "attachment" };
    let mut ascii = String::with_capacity(filename.len());
    for ch in filename.chars() {
        if ch.is_ascii_graphic() && !matches!(ch, '"' | '\\' | ';') {
            ascii.push(ch);
        } else if ch == ' ' {
            ascii.push(' ');
        } else {
            ascii.push('_');
        }
    }
    let ascii = ascii.trim().trim_matches('.');
    let fallback = if ascii.is_empty() { "download" } else { ascii };

    let mut encoded = String::with_capacity(filename.len() * 3);
    for &b in filename.as_bytes() {
        let attr_char = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'!' | b'#' | b'$' | b'&' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
            );
        if attr_char {
            encoded.push(char::from(b));
        } else {
            let _ = write!(encoded, "%{b:02X}");
        }
    }
    format!("{mode}; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

async fn remove_file_best_effort(path: PathBuf) {
    let _ = tokio::task::spawn_blocking(move || {
        let _ = std::fs::remove_file(&path);
    })
    .await;
}

/// The path guard removes the partial upload on body errors or request cancellation.
async fn write_stream_to_temp(
    body: Body,
    files_root: PathBuf,
    space_dir: PathBuf,
    max_bytes: usize,
) -> CoreResult<(TempPath, u64, String)> {
    let temp = tokio::task::spawn_blocking(move || {
        ensure_private_dir(&files_root)?;
        ensure_private_dir(&space_dir)?;
        NamedTempFile::new_in(space_dir)
    })
    .await
    .map_err(|e| CoreError::Storage(format!("creating upload task failed: {e}")))?
    .map_err(|e| CoreError::Storage(format!("creating temp upload file: {e}")))?;
    let (file, path) = temp.into_parts();
    let mut file = tokio::io::BufWriter::new(tokio::fs::File::from_std(file));
    let mut stream = body.into_data_stream();
    let mut total = 0u64;
    let mut hasher = Sha256::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|e| CoreError::InvalidInput(format!("failed to read request body: {e}")))?;
        total = total.saturating_add(chunk.len() as u64);
        if total > max_bytes as u64 {
            return Err(CoreError::InvalidInput(format!(
                "file exceeds maximum size of {max_bytes} bytes"
            )));
        }
        file.write_all(&chunk)
            .await
            .map_err(|e| CoreError::Storage(format!("writing uploaded chunk: {e}")))?;
        hasher.update(&chunk);
    }
    file.flush()
        .await
        .map_err(|e| CoreError::Storage(format!("flushing uploaded file: {e}")))?;
    Ok((path, total, hex_lower(&hasher.finalize())))
}

fn resolve_contained_file(
    files_root: &FsPath,
    space_id: &str,
    storage_rel_path: &str,
) -> CoreResult<PathBuf> {
    let safe_space = safe_path_component(space_id)?;
    let rel = FsPath::new(storage_rel_path);
    let mut comps = rel.components();
    let (Some(Component::Normal(first)), Some(Component::Normal(second)), None) =
        (comps.next(), comps.next(), comps.next())
    else {
        return Err(CoreError::InvalidInput("invalid storage path".into()));
    };
    if first.to_str() != Some(safe_space) {
        return Err(CoreError::NotFound("file".into()));
    }
    let second_str = second
        .to_str()
        .ok_or_else(|| CoreError::InvalidInput("invalid storage filename".into()))?;
    safe_path_component(second_str)?;

    let space_dir = files_root.join(safe_space);
    let canon_space = space_dir
        .canonicalize()
        .map_err(|_| CoreError::NotFound("file".into()))?;
    let candidate = canon_space.join(second_str);
    let meta = std::fs::symlink_metadata(&candidate).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            CoreError::NotFound("file".into())
        } else {
            CoreError::Storage(format!("inspecting stored file: {e}"))
        }
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(CoreError::InvalidInput(
            "stored file is not a regular file".into(),
        ));
    }
    let canon_file = candidate
        .canonicalize()
        .map_err(|_| CoreError::NotFound("file".into()))?;
    if !canon_file.starts_with(&canon_space) || canon_file.parent() != Some(canon_space.as_path()) {
        return Err(CoreError::InvalidInput(
            "stored file escapes space directory".into(),
        ));
    }
    Ok(canon_file)
}

/// Validates and normalizes an optional `target_dir` relative path for session drops.
///
/// Defaults to `.om-uploads`. Rejects absolute paths, `..`, `.`, `.git`, backslashes,
/// drive prefixes, control characters, and overly deep paths.
pub(crate) fn resolve_safe_target_subdir(target_dir: Option<&str>) -> CoreResult<PathBuf> {
    let trimmed = target_dir.map_or("", str::trim);
    if trimmed.is_empty() {
        return Ok(PathBuf::from(DEFAULT_UPLOAD_SUBDIR));
    }
    if trimmed.len() > MAX_TARGET_DIR_BYTES
        || trimmed.contains(['\\', ':'])
        || trimmed.chars().any(char::is_control)
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
    {
        return Err(CoreError::InvalidInput(
            "target_dir must be a clean relative subdirectory".into(),
        ));
    }
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for segment in trimmed.split('/') {
        depth += 1;
        if segment.is_empty()
            || depth > MAX_TARGET_DIR_DEPTH
            || segment == "."
            || segment == ".."
            || segment.eq_ignore_ascii_case(".git")
        {
            return Err(CoreError::InvalidInput(format!(
                "invalid target_dir segment: {segment:?}"
            )));
        }
        out.push(segment);
    }
    Ok(out)
}

/// Retain the transfer's display name on filesystems that can represent it. On
/// Unix, a short hash keeps names with the same truncated stem distinguishable.
#[cfg(unix)]
fn worktree_filename(dir: &FsPath, name: String) -> String {
    const MAX_BYTES: usize = 255;
    if name.len() <= MAX_BYTES
        || !std::fs::symlink_metadata(dir.join(&name))
            .is_err_and(|e| e.raw_os_error() == Some(libc::ENAMETOOLONG))
    {
        return name;
    }
    let digest = Sha256::digest(name.as_bytes());
    let mut suffix = format!("-{}", hex_lower(&digest[..8]));
    if let Some((stem, extension)) = name.rsplit_once('.')
        && !stem.is_empty()
        && !extension.is_empty()
        && extension.chars().count() <= MAX_EXTENSION_CHARS
        && suffix.len() + 1 + extension.len() < MAX_BYTES
    {
        suffix.push('.');
        suffix.push_str(extension);
    }
    let mut end = MAX_BYTES - suffix.len();
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &name[..end])
}

fn copy_file_into_worktree(
    src_file: &FsPath,
    cwd: &FsPath,
    target_subdir: &FsPath,
    filename: &str,
) -> CoreResult<(String, u64)> {
    let cwd_meta = std::fs::metadata(cwd)
        .map_err(|_| CoreError::NotFound("session working directory".into()))?;
    if !cwd_meta.is_dir() {
        return Err(CoreError::InvalidInput(
            "session working directory is not a directory".into(),
        ));
    }
    let canon_cwd = cwd
        .canonicalize()
        .map_err(|e| CoreError::Workspace(format!("resolving session cwd: {e}")))?;

    let mut cur = canon_cwd.clone();
    let mut posix_parts = Vec::new();
    for comp in target_subdir.components() {
        let Component::Normal(seg) = comp else {
            return Err(CoreError::InvalidInput(
                "invalid target_dir component".into(),
            ));
        };
        let seg_str = seg
            .to_str()
            .ok_or_else(|| CoreError::InvalidInput("invalid UTF-8 in target_dir".into()))?;
        if seg_str.eq_ignore_ascii_case(".git") {
            return Err(CoreError::InvalidInput(
                "cannot drop files into .git".into(),
            ));
        }
        cur = cur.join(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(CoreError::InvalidInput(
                        "target directory must not traverse symlinks".into(),
                    ));
                }
                if !meta.is_dir() {
                    return Err(CoreError::InvalidInput(
                        "target path component is not a directory".into(),
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur)
                    .map_err(|err| CoreError::Workspace(format!("creating target dir: {err}")))?;
            }
            Err(e) => {
                return Err(CoreError::Workspace(format!("inspecting target dir: {e}")));
            }
        }
        posix_parts.push(seg_str.to_owned());
    }

    let canon_dest_dir = cur
        .canonicalize()
        .map_err(|e| CoreError::Workspace(format!("resolving target dir: {e}")))?;
    if !canon_dest_dir.starts_with(&canon_cwd) {
        return Err(CoreError::InvalidInput(
            "target directory escapes session working directory".into(),
        ));
    }

    let safe_name = sanitize_filename(filename);
    #[cfg(unix)]
    let safe_name = worktree_filename(&canon_dest_dir, safe_name);
    let dest_file = canon_dest_dir.join(&safe_name);
    match std::fs::symlink_metadata(&dest_file) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(CoreError::InvalidInput(
                    "destination path is a symlink or directory".into(),
                ));
            }
            // Replacing a directory entry must still respect a read-only destination.
            std::fs::OpenOptions::new()
                .write(true)
                .open(&dest_file)
                .map_err(|e| CoreError::Workspace(format!("opening destination file: {e}")))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(CoreError::Workspace(format!(
                "inspecting destination file: {e}"
            )));
        }
    }

    let copied = publish_dropped_file(src_file, &canon_dest_dir, &dest_file)
        .map_err(|e| CoreError::Workspace(format!("copying file into session: {e}")))?;
    let canon_dest_file = dest_file
        .canonicalize()
        .map_err(|e| CoreError::Workspace(format!("verifying dropped file: {e}")))?;
    if !canon_dest_file.starts_with(&canon_cwd) {
        let _ = std::fs::remove_file(&dest_file);
        return Err(CoreError::InvalidInput(
            "dropped file escapes session working directory".into(),
        ));
    }
    posix_parts.push(safe_name);
    Ok((posix_parts.join("/"), copied))
}

struct RemoveOnDrop(Option<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Publish the completed copy in a single rename so a failed write leaves the user's
/// previous file intact and readers never observe a partially delivered attachment.
fn publish_dropped_file(src: &FsPath, dir: &FsPath, dest: &FsPath) -> std::io::Result<u64> {
    let mut source = std::fs::File::open(src)?;
    let mut staged = NamedTempFile::new_in(dir)?;
    let bytes = std::io::copy(&mut source, staged.as_file_mut())?;
    staged
        .as_file()
        .set_permissions(source.metadata()?.permissions())?;
    staged.as_file().sync_all()?;
    // Close the handle and clear Windows temporary attributes before renaming so
    // replacing an open destination uses POSIX rename semantics on NTFS.
    let temp_path = staged.into_temp_path();
    let staged_path = temp_path.keep().map_err(|e| e.error)?;
    let mut cleanup = RemoveOnDrop(Some(staged_path));
    if let Some(path) = cleanup.0.as_deref() {
        std::fs::rename(path, dest)?;
    }
    cleanup.0 = None;
    #[cfg(unix)]
    if let Ok(parent) = std::fs::File::open(dir) {
        let _ = parent.sync_all();
    }
    Ok(bytes)
}

async fn prune_expired_files(db: Db, files_root: PathBuf) {
    let Ok(expired) = db
        .list_expired_team_files(now_ms(), EXPIRED_PRUNE_BATCH)
        .await
    else {
        return;
    };
    for rec in expired {
        if let Ok(Some(removed)) = db.delete_team_file(&rec.space_id, &rec.id).await {
            let root = files_root.clone();
            let space_id = removed.space_id.0;
            let rel = removed.storage_rel_path;
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(path) = resolve_contained_file(&root, &space_id, &rel) {
                    let _ = std::fs::remove_file(path);
                }
            })
            .await;
        }
    }
}

async fn list_files(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<ListFilesQuery>,
) -> ApiResult<Json<ListFilesResponse>> {
    gw.auth.require(&principal, Action::ViewSessions)?;
    let search = non_empty_trimmed(query.q);
    if search
        .as_ref()
        .is_some_and(|q| q.chars().count() > MAX_QUERY_CHARS)
    {
        return Err(CoreError::InvalidInput("search query is too long".into()).into());
    }
    let files = gw
        .app
        .orchestrator
        .db()
        .list_team_files(
            &principal.space_id,
            non_empty_trimmed(query.room_id),
            non_empty_trimmed(query.session_id),
            search,
            now_ms(),
        )
        .await?;
    Ok(Json(ListFilesResponse { files }))
}

async fn upload_file(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Query(query): Query<UploadFileQuery>,
    headers: HeaderMap,
    body: Body,
) -> ApiResult<(StatusCode, Json<TeamFileRecord>)> {
    gw.auth.require(&principal, Action::PromptSession)?;
    if let Some(raw_len) = headers.get(header::CONTENT_LENGTH)
        && let Ok(len_str) = raw_len.to_str()
        && let Ok(len) = len_str.trim().parse::<u64>()
        && len > MAX_TRANSFER_FILE_BYTES as u64
    {
        return Err(CoreError::InvalidInput(format!(
            "file exceeds maximum size of {MAX_TRANSFER_FILE_BYTES} bytes"
        ))
        .into());
    }

    let note = query.note.unwrap_or_default().trim().to_owned();
    if note.chars().count() > MAX_NOTE_CHARS
        || note
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
    {
        return Err(CoreError::InvalidInput(
            "note must be at most 500 characters without control chars".into(),
        )
        .into());
    }

    let now = now_ms();
    let expires_at = match query.ttl_secs {
        None => None,
        Some(0) => {
            return Err(CoreError::InvalidInput("ttl_secs must be positive".into()).into());
        }
        Some(secs) if secs > MAX_TTL_SECS => {
            return Err(CoreError::InvalidInput("ttl_secs exceeds 365 days".into()).into());
        }
        Some(secs) => Some(now.saturating_add((secs as i64).saturating_mul(1_000))),
    };

    let db = gw.app.orchestrator.db();
    let room_id = non_empty_trimmed(query.room_id);
    if let Some(rid) = room_id.as_deref() {
        db.team_room(&principal, rid).await?;
    }
    let session_id = non_empty_trimmed(query.session_id);
    if let Some(sid) = session_id.as_deref() {
        let sid = SessionId::from(sid);
        db.visible_session(&sid, &principal).await?;
    }

    let raw_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .map(percent_decode_utf8)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| non_empty_trimmed(query.filename))
        .unwrap_or_else(|| "upload.bin".to_owned());
    let filename = sanitize_filename(&raw_name);
    let raw_ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok());
    let content_type = normalize_content_type(raw_ct);

    let space_comp = safe_path_component(principal.space_id.as_str())?.to_owned();
    let file_id = uuid::Uuid::now_v7().to_string();
    let files_root = files_root_for_db(db.path());
    let space_dir = files_root.join(&space_comp);
    let final_path = space_dir.join(&file_id);
    let storage_rel_path = format!("{space_comp}/{file_id}");

    let (upload, size_bytes, sha256) =
        write_stream_to_temp(body, files_root.clone(), space_dir, MAX_TRANSFER_FILE_BYTES).await?;

    let new_record = NewTeamFile {
        id: file_id,
        space_id: principal.space_id.clone(),
        room_id,
        session_id,
        filename,
        content_type,
        size_bytes,
        sha256,
        storage_rel_path,
        note,
        uploaded_by: principal.member_id.clone(),
        created_at: now,
        expires_at,
    };
    // Once the entire body has arrived, finish registering the file even if the
    // client disconnects between moving it into place and committing the database row.
    let db = db.clone();
    let saved = tokio::spawn(async move {
        let dest = final_path.clone();
        tokio::task::spawn_blocking(move || upload.persist_noclobber(dest))
            .await
            .map_err(|e| CoreError::Storage(format!("rename task failed: {e}")))?
            .map_err(|e| CoreError::Storage(format!("finalizing uploaded file: {e}")))?;
        let saved = match db.create_team_file(new_record).await {
            Ok(saved) => saved,
            Err(err) => {
                remove_file_best_effort(final_path).await;
                return Err(err);
            }
        };
        gw.team.notify();
        tokio::spawn(prune_expired_files(db, files_root));
        Ok(saved)
    })
    .await
    .map_err(|e| CoreError::Storage(format!("upload commit task failed: {e}")))??;
    Ok((StatusCode::CREATED, Json(saved)))
}

async fn download_file(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Query(query): Query<DownloadQuery>,
) -> ApiResult<Response> {
    gw.auth.require(&principal, Action::ViewSessions)?;
    let db = gw.app.orchestrator.db();
    let record = db
        .get_team_file(&principal.space_id, &id)
        .await?
        .ok_or_else(|| CoreError::NotFound("file".into()))?;
    if record.expires_at.is_some_and(|exp| exp <= now_ms()) {
        return Err(CoreError::NotFound("file has expired".into()).into());
    }

    let files_root = files_root_for_db(db.path());
    let space_id = principal.space_id.0.clone();
    let rel_path = record.storage_rel_path.clone();
    let (file, len) = tokio::task::spawn_blocking(move || {
        let canon = resolve_contained_file(&files_root, &space_id, &rel_path)?;
        let file = std::fs::File::open(&canon).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                CoreError::NotFound("file".into())
            } else {
                CoreError::Storage(format!("opening stored file: {e}"))
            }
        })?;
        let len = file
            .metadata()
            .map_err(|e| CoreError::Storage(format!("inspecting stored file: {e}")))?
            .len();
        if len > MAX_TRANSFER_FILE_BYTES as u64 {
            return Err(CoreError::Storage("stored file exceeds limit".into()));
        }
        Ok((file, len))
    })
    .await
    .map_err(|e| CoreError::Storage(format!("opening download failed: {e}")))??;

    db.increment_team_file_downloads(&principal.space_id, &record.id)
        .await?;

    let want_inline = matches!(query.inline.as_deref(), Some("1" | "true"));
    let safe_inline = is_safe_inline_mime(&record.content_type);
    let inline = want_inline && safe_inline && len <= MAX_INLINE_PREVIEW_BYTES;
    let response_mime = if safe_inline {
        record.content_type.as_str()
    } else {
        "application/octet-stream"
    };
    let disposition = content_disposition_header(&record.filename, inline);

    let mut headers = HeaderMap::new();
    let ct = HeaderValue::from_str(response_mime)
        .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CONTENT_TYPE, ct);
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(len));
    let disp = HeaderValue::from_str(&disposition)
        .unwrap_or_else(|_| HeaderValue::from_static("attachment; filename=\"download\""));
    headers.insert(header::CONTENT_DISPOSITION, disp);
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    let reader = tokio::fs::File::from_std(file).take(len);
    Ok((
        headers,
        Body::from_stream(ReaderStream::with_capacity(reader, 64 * 1024)),
    )
        .into_response())
}

async fn delete_file(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    gw.auth.require(&principal, Action::PromptSession)?;
    let db = gw.app.orchestrator.db();
    let record = db
        .get_team_file(&principal.space_id, &id)
        .await?
        .ok_or_else(|| CoreError::NotFound("file".into()))?;
    if record.uploaded_by != principal.member_id && !principal.role.can(Action::ManageMembers) {
        return Err(CoreError::Forbidden(
            "only the uploader or a space admin can delete this file".into(),
        )
        .into());
    }

    let removed = db.delete_team_file(&principal.space_id, &id).await?;
    if let Some(removed) = removed {
        let files_root = files_root_for_db(db.path());
        let space_id = removed.space_id.0;
        let rel = removed.storage_rel_path;
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(path) = resolve_contained_file(&files_root, &space_id, &rel) {
                let _ = std::fs::remove_file(path);
            }
        })
        .await;
        gw.team.notify();
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn drop_to_session(
    State(gw): State<GatewayState>,
    Extension(principal): Extension<Principal>,
    Path(id): Path<String>,
    Json(req): Json<DropToSessionRequest>,
) -> ApiResult<Json<DropToSessionResponse>> {
    gw.auth.require(&principal, Action::PromptSession)?;
    let db = gw.app.orchestrator.db();
    let record = db
        .get_team_file(&principal.space_id, &id)
        .await?
        .ok_or_else(|| CoreError::NotFound("file".into()))?;
    if record.expires_at.is_some_and(|exp| exp <= now_ms()) {
        return Err(CoreError::NotFound("file has expired".into()).into());
    }

    let session = db.visible_session(&req.session_id, &principal).await?;
    db.require_session_control(&req.session_id, &principal.member_id)
        .await?;

    let cwd = match db.get_worktree(&req.session_id).await? {
        Some(wt) if wt.info.removed_at.is_none() => PathBuf::from(wt.info.path),
        Some(_) => {
            return Err(CoreError::InvalidInput("session worktree has been removed".into()).into());
        }
        None => {
            let p = PathBuf::from(&session.config.cwd);
            if session.config.cwd.is_empty() || !p.is_absolute() {
                return Err(CoreError::InvalidInput(
                    "session has no active working directory".into(),
                )
                .into());
            }
            p
        }
    };

    let target_subdir = resolve_safe_target_subdir(req.target_dir.as_deref())?;
    let files_root = files_root_for_db(db.path());
    let space_id = principal.space_id.0.clone();
    let rel_path = record.storage_rel_path.clone();
    let filename = record.filename.clone();

    let (relative_path, size_bytes) =
        tokio::task::spawn_blocking(move || -> CoreResult<(String, u64)> {
            let src = resolve_contained_file(&files_root, &space_id, &rel_path)?;
            copy_file_into_worktree(&src, &cwd, &target_subdir, &filename)
        })
        .await
        .map_err(|e| CoreError::Workspace(format!("drop-to-session task failed: {e}")))??;

    Ok(Json(DropToSessionResponse {
        session_id: req.session_id,
        relative_path,
        size_bytes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_filename_strips_paths_controls_dots_and_caps_length() {
        assert_eq!(sanitize_filename("../../etc/passwd"), "passwd");
        assert_eq!(
            sanitize_filename(r"C:\Users\alice\Desktop\report final.pdf"),
            "report final.pdf"
        );
        assert_eq!(
            sanitize_filename("  ...hidden\0\r\n  file.txt  "),
            "hidden file.txt"
        );
        assert_eq!(sanitize_filename("a   b\t\nc.png"), "a bc.png");
        assert_eq!(sanitize_filename("..."), "unnamed.bin");
        assert_eq!(sanitize_filename("/"), "unnamed.bin");
        assert_eq!(sanitize_filename("\0\r\n   "), "unnamed.bin");
        assert_eq!(
            sanitize_filename("设计方案 (终稿).png"),
            "设计方案 (终稿).png"
        );

        let long_name = format!("{}.png", "a".repeat(220));
        let capped = sanitize_filename(&long_name);
        assert!(capped.chars().count() <= MAX_FILENAME_CHARS);
        assert!(capped.ends_with(".png"));
    }

    #[test]
    fn percent_decode_handles_utf8_and_preserves_plus() {
        assert_eq!(
            percent_decode_utf8("%E8%AE%BE%E8%AE%A1%20a+b.png"),
            "设计 a+b.png"
        );
        assert_eq!(percent_decode_utf8("100%ZZ.txt"), "100%ZZ.txt");
    }

    #[test]
    fn safe_inline_mime_blocks_xss_vectors() {
        for ok in [
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "text/plain",
            "text/plain; charset=utf-8",
            "APPLICATION/JSON",
        ] {
            assert!(is_safe_inline_mime(ok), "expected safe inline mime: {ok}");
        }
        for blocked in [
            "text/html",
            "text/html; charset=utf-8",
            "image/svg+xml",
            "application/javascript",
            "application/xhtml+xml",
            "application/pdf",
            "application/octet-stream",
            "",
        ] {
            assert!(
                !is_safe_inline_mime(blocked),
                "expected blocked mime: {blocked}"
            );
        }
    }

    #[test]
    fn content_disposition_produces_ascii_and_utf8_filename_star() {
        let header = content_disposition_header("需求\"方案\".png", false);
        assert!(header.is_ascii());
        assert!(header.starts_with("attachment; filename=\""));
        assert!(header.contains("filename*=UTF-8''"));

        let inline_hdr = content_disposition_header("photo.png", true);
        assert!(inline_hdr.starts_with("inline; filename=\"photo.png\""));
    }

    #[test]
    fn safe_target_subdir_rejects_traversal_and_git() {
        assert_eq!(
            resolve_safe_target_subdir(None).unwrap(),
            PathBuf::from(".om-uploads")
        );
        assert_eq!(
            resolve_safe_target_subdir(Some("   ")).unwrap(),
            PathBuf::from(".om-uploads")
        );
        assert_eq!(
            resolve_safe_target_subdir(Some("assets/uploads")).unwrap(),
            PathBuf::from("assets").join("uploads")
        );
        for bad in [
            "../escape",
            "a/../b",
            "/etc/passwd",
            r"a\b",
            ".git",
            "sub/.GIT/hooks",
            "a//b",
            "C:foo",
            "bad\0dir",
            "a/b/c/d/e/f/g/h/i",
        ] {
            assert!(
                resolve_safe_target_subdir(Some(bad)).is_err(),
                "expected invalid target_dir: {bad}"
            );
        }
    }

    #[test]
    #[cfg(unix)]
    fn long_unicode_drops_preserve_extensions_and_distinct_contents() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("source");
        let sub = FsPath::new("uploads");
        let prefix = format!("📄{}", "文".repeat(90));
        let mut dropped = Vec::new();
        for tail in ["甲", "乙"] {
            let name = format!("{prefix}{tail}.数据");
            std::fs::write(&src, tail.as_bytes()).unwrap();
            let (rel, _) = copy_file_into_worktree(&src, dir.path(), sub, &name).unwrap();
            let leaf = rel.strip_prefix("uploads/").unwrap();
            assert!(leaf.starts_with('📄') && leaf.ends_with(".数据"));
            if leaf != name {
                assert!(leaf.len() <= 255);
            }
            dropped.push(dir.path().join(rel));
        }
        assert_ne!(dropped[0], dropped[1]);
        assert_eq!(std::fs::read_to_string(&dropped[0]).unwrap(), "甲");
        assert_eq!(std::fs::read_to_string(&dropped[1]).unwrap(), "乙");

        let exact = format!("{}ab.txt", "文".repeat(83));
        assert_eq!(exact.len(), 255);
        let (rel, _) = copy_file_into_worktree(&src, dir.path(), sub, &exact).unwrap();
        assert_eq!(rel, format!("uploads/{exact}"));

        // A long multibyte extension must not squeeze out the stem into a leading-`-` name.
        let long_ext = format!("📄{}.{}ab", "a".repeat(20), "文".repeat(78));
        assert!(long_ext.chars().count() <= MAX_FILENAME_CHARS);
        assert!(long_ext.len() > 255);
        let (rel, _) = copy_file_into_worktree(&src, dir.path(), sub, &long_ext).unwrap();
        let leaf = rel.strip_prefix("uploads/").unwrap();
        assert!(
            leaf.starts_with('📄'),
            "expected non-empty stem, got {leaf}"
        );
        assert!(!leaf.starts_with('-'));
        if leaf != long_ext {
            assert!(leaf.len() <= 255);
        }
    }

    #[test]
    fn copy_file_into_worktree_copies_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.bin");
        std::fs::write(&src, b"hello quick transfer").unwrap();

        let cwd = dir.path().join("worktree");
        std::fs::create_dir(&cwd).unwrap();

        let sub = resolve_safe_target_subdir(None).unwrap();
        let (rel, size) = copy_file_into_worktree(&src, &cwd, &sub, "../demo.txt").unwrap();
        assert_eq!(rel, ".om-uploads/demo.txt");
        assert_eq!(size, 20);
        assert_eq!(
            std::fs::read(cwd.join(".om-uploads").join("demo.txt")).unwrap(),
            b"hello quick transfer"
        );

        // A process already reading the old file must see one complete version.
        let staged_path = cwd.join(&rel);
        let mut reader = std::fs::File::open(&staged_path).unwrap();
        std::fs::write(&src, b"new version").unwrap();
        copy_file_into_worktree(&src, &cwd, &sub, "demo.txt").unwrap();
        let mut original = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut original).unwrap();
        assert_eq!(original, b"hello quick transfer");
        assert_eq!(std::fs::read(staged_path).unwrap(), b"new version");

        // Failed rename cleans up the staged temp file without leaving orphans.
        let fail_dir = dir.path().join("fail-dir");
        std::fs::create_dir(&fail_dir).unwrap();
        assert!(publish_dropped_file(&src, &fail_dir, &fail_dir).is_err());
        assert!(std::fs::read_dir(&fail_dir).unwrap().next().is_none());

        #[cfg(unix)]
        {
            let outside = dir.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, cwd.join("linkdir")).unwrap();
            let link_sub = resolve_safe_target_subdir(Some("linkdir")).unwrap();
            assert!(copy_file_into_worktree(&src, &cwd, &link_sub, "evil.txt").is_err());

            let outside_file = outside.join("victim.txt");
            std::fs::write(&outside_file, b"keep").unwrap();
            let link_file = cwd.join(".om-uploads").join("symlink.txt");
            std::os::unix::fs::symlink(&outside_file, &link_file).unwrap();
            assert!(copy_file_into_worktree(&src, &cwd, &sub, "symlink.txt").is_err());
            assert_eq!(std::fs::read(&outside_file).unwrap(), b"keep");
        }
    }

    #[tokio::test]
    async fn cancelling_an_upload_removes_its_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("files");
        let space = root.join("space-1");
        let body = Body::from_stream(
            futures::stream::iter([Ok::<_, std::io::Error>(Bytes::from_static(b"partial"))])
                .chain(futures::stream::pending()),
        );
        let writer = tokio::spawn(write_stream_to_temp(body, root, space.clone(), 1024));
        // Wait until the blocking writer owns a real file before cancelling the request.
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while !std::fs::read_dir(&space).is_ok_and(|mut files| files.next().is_some()) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        writer.abort();
        assert!(writer.await.unwrap_err().is_cancelled());
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while std::fs::read_dir(&space).unwrap().next().is_some() {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("cancelled upload should release its temp file");
    }

    #[tokio::test]
    async fn streaming_upload_computes_sha256_and_enforces_limit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("files");
        let space_dir = root.join("space-1");

        let chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from_static(b"hello ")),
            Ok(Bytes::from_static(b"streaming ")),
            Ok(Bytes::from_static(b"world")),
        ];
        let body = Body::from_stream(futures::stream::iter(chunks));
        let (temp, size, digest) =
            write_stream_to_temp(body, root.clone(), space_dir.clone(), 1024)
                .await
                .unwrap();
        assert_eq!(size, 21);
        let expected = hex_lower(&Sha256::digest(b"hello streaming world"));
        assert_eq!(digest, expected);
        assert_eq!(std::fs::read(&temp).unwrap(), b"hello streaming world");

        // Exceeding max_bytes fails and removes the partial temp file.
        drop(temp);
        let big_chunks: Vec<Result<Bytes, std::io::Error>> = vec![
            Ok(Bytes::from(vec![b'x'; 8])),
            Ok(Bytes::from(vec![b'y'; 8])),
        ];
        let big_body = Body::from_stream(futures::stream::iter(big_chunks));
        let err = write_stream_to_temp(big_body, root, space_dir.clone(), 10)
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::InvalidInput(_)));
        assert!(std::fs::read_dir(space_dir).unwrap().next().is_none());
    }
}
