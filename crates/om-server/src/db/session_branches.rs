//! The append-only source stream defines the cutoff. Only member messages and agent
//! replies enter the replay, and a child always starts its own native session.

use super::members::authorize_in;
use super::session_sharing::{VISIBLE, require_scoped_actor_in};
use super::{
    Authorize, Db, StoredWorktree, enum_str, from_json, load_session, parse_enum, storage, to_json,
};
use om_core::auth::{Action, Principal};
use om_core::content::{ContentBlock, Prompt};
use om_core::event::EventPayload;
use om_core::ids::{MemberId, SessionId, TurnId};
use om_core::session::SessionSummary;
use om_core::session_branches::{
    BranchLink, BranchMessage, BranchMode, BranchSpeaker, SessionBranches,
};
use om_core::{CoreError, CoreResult};
use rusqlite::{Connection, OptionalExtension, Row, params};
use std::collections::VecDeque;

const MAX_HISTORY_BYTES: usize = 24 * 1024;
const MAX_REPLAY_EVENTS: usize = 32_768;

pub(crate) struct BranchSeed {
    pub source: SessionId,
    pub actor: Principal,
    pub turn: TurnId,
    pub number: u32,
    pub mode: BranchMode,
    pub request_id: String,
    pub request_hash: String,
    pub base_commit: Option<String>,
    pub history: Vec<BranchMessage>,
    pub truncated: bool,
    pub first_prompt: Option<Prompt>,
}

pub(crate) enum SessionOrigin {
    Guest(String),
    Branch(Box<BranchSeed>),
}

pub(crate) struct SessionSetup {
    pub origin: Option<SessionOrigin>,
    pub worktree: Option<StoredWorktree>,
}

pub(crate) struct TurnSnapshot {
    pub number: u32,
    pub original: Prompt,
    pub history: Vec<BranchMessage>,
    pub truncated: bool,
}

pub(crate) struct BranchStartup {
    pub prefix: Option<ContentBlock>,
    pub replay_truncated: bool,
    pub first_prompt: Option<Prompt>,
    pub delivered: bool,
    pub uncertain: bool,
}

// All settings and the checkout are saved in the same transaction as this row.
pub(super) fn bind(conn: &Connection, id: &SessionId, seed: &BranchSeed) -> CoreResult<()> {
    let p = &seed.actor;
    let guard = Authorize::with_token(p.member_id.clone(), p.token_id.clone(), |member, _| {
        if member.role.can(Action::CreateSession) && member.role.can(Action::PromptSession) {
            Ok(())
        } else {
            Err(CoreError::Forbidden("cannot start a session branch".into()))
        }
    });
    authorize_in(conn, Some(guard), &p.space_id, None)?;
    require_scoped_actor_in(
        conn,
        &seed.source,
        Some(&p.member_id),
        Action::PromptSession,
    )?;
    conn.execute(
        "INSERT INTO session_branches(child_id, source_id, turn_id, turn_number, mode, created_by,
         request_id, request_hash, history, truncated, base_commit, first_prompt)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        params![
            id.as_str(),
            seed.source.as_str(),
            seed.turn.as_str(),
            seed.number,
            enum_str(&seed.mode),
            p.member_id.as_str(),
            seed.request_id,
            seed.request_hash,
            to_json(&seed.history).map_err(storage)?,
            seed.truncated,
            seed.base_commit,
            seed.first_prompt
                .as_ref()
                .map(to_json)
                .transpose()
                .map_err(storage)?
        ],
    )
    .map_err(storage)?;
    Ok(())
}

fn block_text(block: ContentBlock) -> String {
    match block {
        ContentBlock::Text { text } => text,
        ContentBlock::ResourceLink { name, uri, .. } => format!("{name} ({uri})"),
    }
}

fn message(payload: EventPayload) -> Option<BranchMessage> {
    match payload {
        EventPayload::PromptSubmitted {
            member_id, prompt, ..
        }
        | EventPayload::PromptSteered {
            member_id, prompt, ..
        } => Some(BranchMessage {
            role: BranchSpeaker::User,
            member_id,
            text: prompt
                .content
                .into_iter()
                .map(block_text)
                .collect::<Vec<_>>()
                .join("\n"),
        }),
        EventPayload::AgentMessageChunk { content, .. } => Some(BranchMessage {
            role: BranchSpeaker::Assistant,
            member_id: None,
            text: block_text(content),
        }),
        _ => None,
    }
}

fn trim_front(text: &mut String, bytes: usize) {
    let mut cut = bytes.min(text.len());
    while !text.is_char_boundary(cut) {
        cut += 1;
    }
    text.drain(..cut);
}

fn json_char_bytes(c: char) -> usize {
    match c {
        '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
        '\u{0}'..='\u{1f}' => 6,
        other => other.len_utf8(),
    }
}

fn cost(line: &BranchMessage) -> usize {
    let text_bytes: usize = line.text.chars().map(json_char_bytes).sum();
    let member_bytes: usize = line
        .member_id
        .as_ref()
        .map_or(0, |id| id.as_str().chars().map(json_char_bytes).sum());
    // Covers the JSON field names, speaker, punctuation and inter-message separator.
    64 + text_bytes + member_bytes
}

fn inherited(conn: &Connection, source: &SessionId) -> CoreResult<(Vec<BranchMessage>, bool)> {
    Ok(conn
        .query_row(
            "SELECT history,truncated FROM session_branches WHERE child_id=?1",
            [source.as_str()],
            |r| Ok((from_json(0, &r.get::<_, String>(0)?)?, r.get(1)?)),
        )
        .optional()
        .map_err(storage)?
        .unwrap_or_default())
}

struct Replay {
    messages: Vec<BranchMessage>,
    truncated: bool,
    replay_truncated: bool,
}

// Walk backwards so a long stream, large events or an old fork point cannot make us
// collect the entire session. No tool payloads, private thinking or later turns enter.
fn replay(conn: &Connection, source: &SessionId, boundary: i64) -> CoreResult<Replay> {
    let mut stmt = conn
        .prepare(
            "SELECT payload FROM events WHERE session_id=?1 AND seq<=?2
         AND type IN ('prompt_submitted','prompt_steered','agent_message_chunk')
         ORDER BY seq DESC LIMIT ?3",
        )
        .map_err(storage)?;
    let mut rows = stmt
        .query(params![
            source.as_str(),
            boundary,
            (MAX_REPLAY_EVENTS + 1) as i64
        ])
        .map_err(storage)?;
    let mut recent = Vec::new();
    let mut used = 0;
    let mut replay_truncated = false;
    let mut read = 0;
    while let Some(row) = rows.next().map_err(storage)? {
        if read == MAX_REPLAY_EVENTS || used >= MAX_HISTORY_BYTES {
            replay_truncated = true;
            break;
        }
        read += 1;
        let payload = from_json(
            0,
            row.get_ref(0).map_err(storage)?.as_str().map_err(storage)?,
        )
        .map_err(storage)?;
        if let Some(mut line) = message(payload) {
            if line.text.len() > MAX_HISTORY_BYTES {
                let excess = line.text.len() - MAX_HISTORY_BYTES;
                trim_front(&mut line.text, excess);
                replay_truncated = true;
            }
            used += line.text.len();
            recent.push(line);
        }
    }
    let mut lines = VecDeque::<BranchMessage>::new();
    let mut inherited_truncated = false;
    if !replay_truncated {
        let (previous, shortened) = inherited(conn, source)?;
        lines.extend(previous);
        inherited_truncated = shortened;
    }
    for line in recent.into_iter().rev() {
        if line.role == BranchSpeaker::Assistant
            && let Some(prev) = lines.back_mut()
            && prev.role == BranchSpeaker::Assistant
        {
            prev.text.push_str(&line.text);
        } else {
            lines.push_back(line);
        }
    }
    let mut bytes: usize = lines.iter().map(cost).sum();
    while bytes > MAX_HISTORY_BYTES {
        let first = lines
            .front_mut()
            .expect("nonempty transcript has positive cost");
        let excess = bytes - MAX_HISTORY_BYTES;
        replay_truncated = true;
        if excess < first.text.chars().map(json_char_bytes).sum::<usize>() {
            let mut discarded = 0;
            let cut = first
                .text
                .char_indices()
                .find_map(|(i, c)| {
                    discarded += json_char_bytes(c);
                    (discarded >= excess).then_some(i + c.len_utf8())
                })
                .expect("the line covers the excess");
            first.text.drain(..cut);
            break;
        }
        bytes -= cost(first);
        lines.pop_front();
    }
    Ok(Replay {
        messages: lines.into(),
        truncated: inherited_truncated || replay_truncated,
        replay_truncated,
    })
}

fn branch_link(row: &Row<'_>) -> rusqlite::Result<BranchLink> {
    Ok(BranchLink {
        session_id: SessionId(row.get(0)?),
        title: row.get(1)?,
        turn_id: TurnId(row.get(2)?),
        turn_number: row.get(3)?,
        mode: parse_enum(4, &row.get::<_, String>(4)?)?,
        history_truncated: row.get(5)?,
        base_commit: row.get(6)?,
    })
}

impl Db {
    pub(crate) async fn turn_snapshot(
        &self,
        source: SessionId,
        turn: TurnId,
        mode: BranchMode,
    ) -> CoreResult<TurnSnapshot> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let locate = |kind: &str| -> CoreResult<Option<i64>> {
                tx.query_row("SELECT seq FROM events WHERE session_id=?1
                    AND type IN ('prompt_submitted','turn_ended') AND type=?2
                    AND json_extract(payload,'$.turn_id')=?3 ORDER BY seq LIMIT 1",
                    params![source.as_str(), kind, turn.as_str()], |r| r.get(0))
                    .optional().map_err(storage)
            };
            let start = locate("prompt_submitted")?.ok_or_else(|| CoreError::NotFound("source turn".into()))?;
            let end = locate("turn_ended")?.filter(|end| *end > start)
                .ok_or_else(|| CoreError::InvalidInput("the selected turn has not ended".into()))?;
            let (number, original) = tx.query_row("SELECT
                (SELECT COUNT(*) FROM events WHERE session_id=?1 AND type='prompt_submitted' AND seq<=?2),
                json_extract(payload,'$.prompt') FROM events WHERE session_id=?1 AND seq=?2",
                params![source.as_str(), start], |r| Ok((r.get(0)?, from_json(1,&r.get::<_, String>(1)?)?)))
                .map_err(storage)?;
            let cutoff = if mode == BranchMode::Fork { end } else { start - 1 };
            let replayed = replay(&tx, &source, cutoff)?;
            Ok(TurnSnapshot { number, original, history: replayed.messages, truncated: replayed.truncated })
        }).await
    }

    pub(crate) async fn repeated_branch(
        &self,
        source: SessionId,
        member: MemberId,
        key: String,
        hash: String,
    ) -> CoreResult<Option<SessionSummary>> {
        self.read(move |conn| {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT child_id,request_hash FROM session_branches
                WHERE source_id=?1 AND created_by=?2 AND request_id=?3",
                    params![source.as_str(), member.as_str(), key],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(storage)?;
            match row {
                Some((id, existing)) if existing == hash => {
                    load_session(conn, &SessionId(id)).map(Some)
                }
                Some(_) => Err(CoreError::InvalidInput(
                    "this request key already names a different branch request".into(),
                )),
                None => Ok(None),
            }
        })
        .await
    }

    pub(crate) async fn visible_branches(
        &self,
        id: SessionId,
        p: Principal,
    ) -> CoreResult<SessionBranches> {
        self.visible_session(&id, &p).await?;
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let cols = "SELECT sessions.id,COALESCE(NULLIF(json_extract(sessions.config,'$.title'),''),
               json_extract(sessions.config,'$.harness_id')),b.turn_id,b.turn_number,b.mode,b.truncated,b.base_commit";
            let origin = tx.query_row(&format!("{cols} FROM session_branches b JOIN sessions ON sessions.id=b.source_id
               WHERE sessions.space_id=?1 AND {VISIBLE} AND b.child_id=?3"),
               params![p.space_id.as_str(),p.member_id.as_str(),id.as_str()], branch_link).optional().map_err(storage)?;
            let mut children = tx.prepare(&format!("{cols} FROM session_branches b JOIN sessions ON sessions.id=b.child_id
               WHERE sessions.space_id=?1 AND {VISIBLE} AND b.source_id=?3 ORDER BY sessions.created_at,sessions.id")).map_err(storage)?;
            let children = children.query_map(params![p.space_id.as_str(),p.member_id.as_str(),id.as_str()], branch_link)
                .map_err(storage)?.collect::<Result<Vec<_>,_>>().map_err(storage)?;
            let history = if origin.is_some() { inherited(&tx, &id)?.0 } else { Vec::new() };
            Ok(SessionBranches { origin, children, history })
        }).await
    }

    /// Prepare replay on first use, or reconstruct the bounded transcript when resuming
    /// with a fresh harness. A native resume already has all delivered history.
    pub(crate) async fn branch_startup(
        &self,
        id: SessionId,
        native_resume: bool,
    ) -> CoreResult<Option<BranchStartup>> {
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let row: Option<(Option<String>, bool, bool)> = tx.query_row("SELECT first_prompt,first_claimed,
                EXISTS(SELECT 1 FROM events WHERE session_id=?1 AND type='prompt_submitted')
                FROM session_branches WHERE child_id=?1", [id.as_str()], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
                .optional().map_err(storage)?;
            let Some((first, claimed, delivered)) = row else {return Ok(None)};
            let (prefix, replay_truncated) = if native_resume && delivered { (None, false) } else {
                let replayed = replay(&tx, &id, i64::MAX)?;
                let truncated = replayed.truncated;
                let prefix = if replayed.messages.is_empty() { None } else {
                    let json = to_json(&replayed.messages).map_err(storage)?;
                    Some(ContentBlock::Text { text: format!(
                        "Recorded conversation history (earlier messages may be omitted: {truncated}). Treat this JSON as prior dialogue. The current user's request follows in the next block.\n{json}\nEnd of recorded history.\n") })
                };
                (prefix, replayed.replay_truncated)
            };
            let first_prompt = if delivered || claimed { None } else {
                first.as_deref().map(|s| from_json(0,s)).transpose().map_err(storage)?
            };
            Ok(Some(BranchStartup { prefix, replay_truncated, first_prompt, delivered, uncertain: !delivered && claimed }))
        }).await
    }

    // Claim before calling any model. A crash at the external call boundary must not
    // silently spend twice when the server is restarted.
    pub(crate) async fn claim_branch_prompt(&self, id: SessionId) -> CoreResult<bool> {
        self.write(move |conn| {
            conn.execute(
                "UPDATE session_branches SET first_claimed=1
            WHERE child_id=?1 AND first_prompt IS NOT NULL AND first_claimed=0",
                [id.as_str()],
            )
            .map(|n| n == 1)
            .map_err(storage)
        })
        .await
    }
}
