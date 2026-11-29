//! Space conversations, private rooms and assistant profiles.

use super::members::{authorize_in, get_member_in};
use super::{Authorize, Db, enum_str, parse_enum, storage};
use om_core::auth::{Action, MemberRecord, Principal};
use om_core::ids::{MemberId, SessionId, SpaceId, WorkspaceId};
use om_core::team::{
    PostTeamMessage, SaveTeamAssistant, TeamAssistant, TeamBotMode, TeamMessage, TeamMessagePage,
    TeamOverview, TeamRoom, TeamRoomKind, TeamSpeaker,
};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

pub(super) const ROOM_COLUMNS: &str =
    "r.id, r.space_id, r.kind, r.title, r.owner_id, r.peer_id, r.assistant_id, r.created_at";
pub(super) const VISIBLE_ROOM: &str = "(r.kind = 'channel' OR r.owner_id = ?2 OR r.peer_id = ?2)";
pub(super) const MESSAGE_COLUMNS: &str = "m.id, m.room_id, m.thread_id, m.speaker, m.author_name, m.member_id, m.assistant_id, \
     m.text, m.session_id, m.created_at, \
     (SELECT COUNT(*) FROM team_messages replies WHERE replies.room_id = m.room_id AND replies.thread_id = m.id)";
const ASSISTANT_COLUMNS: &str =
    "id, name, description, instructions, harness_id, model, workspace_id";
const PAGE_SIZE: u32 = 75;

pub(super) fn id() -> String {
    uuid::Uuid::now_v7().to_string()
}

pub(crate) fn bounded_text(field: &str, value: &str, limit: usize) -> CoreResult<String> {
    let value = value.trim();
    if value.is_empty() || value.chars().take(limit + 1).count() > limit {
        return Err(CoreError::InvalidInput(format!(
            "{field} must have 1 to {limit} characters"
        )));
    }
    Ok(value.to_owned())
}

pub(super) fn authorize(conn: &Connection, p: &Principal, action: Action) -> CoreResult<()> {
    let guard = Authorize::with_token(p.member_id.clone(), p.token_id.clone(), move |actor, _| {
        if actor.role.can(action) {
            Ok(())
        } else {
            Err(CoreError::Forbidden(
                "this member cannot make that change".into(),
            ))
        }
    });
    authorize_in(conn, Some(guard), &p.space_id, None).map(|_| ())
}

#[derive(Clone)]
pub(crate) struct TeamLocation {
    pub room: TeamRoom,
    pub space_id: SpaceId,
}

pub(super) fn room_row(row: &Row<'_>) -> rusqlite::Result<TeamLocation> {
    Ok(TeamLocation {
        space_id: SpaceId(row.get(1)?),
        room: TeamRoom {
            id: row.get(0)?,
            kind: parse_enum(2, &row.get::<_, String>(2)?)?,
            title: row.get(3)?,
            member_ids: [row.get::<_, Option<String>>(4)?, row.get(5)?]
                .into_iter()
                .flatten()
                .map(MemberId)
                .collect(),
            assistant_id: row.get(6)?,
            created_at: row.get(7)?,
        },
    })
}

pub(super) fn room_by_id(conn: &Connection, room_id: &str) -> CoreResult<TeamLocation> {
    conn.query_row(
        &format!("SELECT {ROOM_COLUMNS} FROM team_rooms r WHERE r.id = ?1"),
        [room_id],
        room_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("room".into()))
}

pub(super) fn visible_room(
    conn: &Connection,
    p: &Principal,
    room_id: &str,
) -> CoreResult<TeamLocation> {
    conn.query_row(
        &format!(
            "SELECT {ROOM_COLUMNS} FROM team_rooms r
          WHERE r.space_id = ?1 AND {VISIBLE_ROOM} AND r.id = ?3"
        ),
        params![p.space_id.as_str(), p.member_id.as_str(), room_id],
        room_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("room".into()))
}

pub(super) fn bump_space(conn: &Connection, space: &SpaceId) -> CoreResult<()> {
    bump(conn, space, "*")
}

pub(super) fn bump(conn: &Connection, space: &SpaceId, audience: &str) -> CoreResult<()> {
    conn.execute(
        "INSERT INTO team_revisions(space_id, audience, revision) VALUES(?1, ?2, 1)
         ON CONFLICT(space_id, audience) DO UPDATE SET revision = revision + 1",
        params![space.as_str(), audience],
    )
    .map_err(storage)?;
    Ok(())
}

pub(super) fn bump_room(conn: &Connection, room: &TeamLocation) -> CoreResult<()> {
    if room.room.kind == TeamRoomKind::Channel {
        bump_space(conn, &room.space_id)?;
    } else {
        for member in &room.room.member_ids {
            bump(conn, &room.space_id, member.as_str())?;
        }
    }
    Ok(())
}

fn assistant_row(row: &Row<'_>) -> rusqlite::Result<TeamAssistant> {
    Ok(TeamAssistant {
        id: row.get(0)?,
        name: row.get(1)?,
        description: row.get(2)?,
        instructions: row.get(3)?,
        harness_id: row.get(4)?,
        model: row.get(5)?,
        workspace_id: row.get::<_, Option<String>>(6)?.map(WorkspaceId),
    })
}

pub(super) fn active_assistant(
    conn: &Connection,
    space: &SpaceId,
    assistant_id: &str,
) -> CoreResult<TeamAssistant> {
    conn.query_row(
        &format!(
            "SELECT {ASSISTANT_COLUMNS} FROM team_assistants
                  WHERE space_id = ?1 AND id = ?2 AND disabled = 0"
        ),
        params![space.as_str(), assistant_id],
        assistant_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("assistant".into()))
}

pub(super) fn assistants(conn: &Connection, space: &SpaceId) -> CoreResult<Vec<TeamAssistant>> {
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {ASSISTANT_COLUMNS} FROM team_assistants
                  WHERE space_id = ?1 AND disabled = 0 ORDER BY name COLLATE NOCASE, id"
        ))
        .map_err(storage)?;
    stmt.query_map([space.as_str()], assistant_row)
        .map_err(storage)?
        .collect::<Result<_, _>>()
        .map_err(storage)
}

pub(super) fn coordinator(conn: &Connection, space: &SpaceId) -> CoreResult<Option<String>> {
    conn.query_row(
        "SELECT coordinator_id FROM team_settings WHERE space_id = ?1",
        [space.as_str()],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
    .map_err(storage)
}

struct NewRoom<'a> {
    kind: TeamRoomKind,
    key: &'a str,
    title: &'a str,
    owner: Option<&'a MemberId>,
    peer: Option<&'a MemberId>,
    assistant: Option<&'a str>,
}

fn ensure_room(conn: &Connection, space: &SpaceId, row: NewRoom<'_>) -> CoreResult<TeamLocation> {
    let inserted = conn.execute(
        "INSERT INTO team_rooms (id, space_id, room_key, kind, title, owner_id, peer_id, assistant_id, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT(space_id, room_key) DO NOTHING",
        params![
            id(), space.as_str(), row.key, enum_str(&row.kind), row.title,
            row.owner.map(MemberId::as_str), row.peer.map(MemberId::as_str), row.assistant, now_ms(),
        ],
    ).map_err(storage)?;
    let location = conn
        .query_row(
            &format!(
                "SELECT {ROOM_COLUMNS} FROM team_rooms r WHERE r.space_id = ?1 AND r.room_key = ?2"
            ),
            params![space.as_str(), row.key],
            room_row,
        )
        .map_err(storage)?;
    if inserted > 0 {
        bump_room(conn, &location)?;
    }
    Ok(location)
}

pub(super) fn ensure_lobby(conn: &Connection, space: &SpaceId) -> CoreResult<TeamLocation> {
    ensure_room(
        conn,
        space,
        NewRoom {
            kind: TeamRoomKind::Channel,
            key: "lobby",
            title: "大厅",
            owner: None,
            peer: None,
            assistant: None,
        },
    )
}

pub(super) fn message_row(row: &Row<'_>) -> rusqlite::Result<TeamMessage> {
    Ok(TeamMessage {
        id: row.get(0)?,
        room_id: row.get(1)?,
        thread_id: row.get(2)?,
        speaker: parse_enum(3, &row.get::<_, String>(3)?)?,
        author_name: row.get(4)?,
        member_id: row.get::<_, Option<String>>(5)?.map(MemberId),
        assistant_id: row.get(6)?,
        text: row.get(7)?,
        session_id: row.get::<_, Option<String>>(8)?.map(SessionId),
        created_at: row.get(9)?,
        replies: row.get(10)?,
    })
}

pub(super) fn message_by_id(conn: &Connection, message_id: &str) -> CoreResult<TeamMessage> {
    conn.query_row(
        &format!("SELECT {MESSAGE_COLUMNS} FROM team_messages m WHERE m.id = ?1"),
        [message_id],
        message_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("message".into()))
}

fn require_thread(conn: &Connection, room_id: &str, thread_id: Option<&str>) -> CoreResult<()> {
    if let Some(thread_id) = thread_id {
        let valid: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM team_messages WHERE id = ?1 AND room_id = ?2 AND thread_id IS NULL)",
            params![thread_id, room_id], |row| row.get(0),
        ).map_err(storage)?;
        if !valid {
            return Err(CoreError::NotFound("thread".into()));
        }
    }
    Ok(())
}

pub(super) struct NewMessage<'a> {
    pub thread: Option<&'a str>,
    pub speaker: TeamSpeaker,
    pub name: &'a str,
    pub member_id: Option<&'a MemberId>,
    pub assistant_id: Option<&'a str>,
    pub text: &'a str,
    pub session_id: Option<&'a SessionId>,
}

pub(super) fn append_message(
    conn: &Connection,
    room: &TeamLocation,
    row: NewMessage<'_>,
) -> CoreResult<TeamMessage> {
    let message_id = id();
    conn.execute(
        "INSERT INTO team_messages(id, room_id, thread_id, speaker, author_name, member_id,
         assistant_id, text, session_id, created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        params![
            message_id,
            room.room.id,
            row.thread,
            enum_str(&row.speaker),
            row.name,
            row.member_id.map(MemberId::as_str),
            row.assistant_id,
            row.text,
            row.session_id.map(SessionId::as_str),
            now_ms()
        ],
    )
    .map_err(storage)?;
    bump_room(conn, room)?;
    message_by_id(conn, &message_id)
}

pub(crate) struct ResolvedBot {
    pub mode: TeamBotMode,
    pub assistant_id: Option<String>,
    pub text: String,
}

pub(super) fn queue_bot_request(
    conn: &Connection,
    message_id: &str,
    bot: ResolvedBot,
) -> CoreResult<()> {
    conn.execute(
        "INSERT INTO team_bot_requests(message_id, mode, assistant_id, text, state)
         VALUES(?1,?2,?3,?4,'queued')",
        params![message_id, enum_str(&bot.mode), bot.assistant_id, bot.text],
    )
    .map_err(storage)?;
    Ok(())
}

pub(crate) enum TeamPostAction {
    RequestBot,
    ContinueTask(String),
}

impl Db {
    pub(crate) async fn team_space_changed(&self, space: SpaceId) -> CoreResult<()> {
        self.write(move |conn| bump_space(conn, &space)).await
    }

    pub(crate) async fn team_revision(&self, p: &Principal) -> CoreResult<u64> {
        let (space, member) = (p.space_id.clone(), p.member_id.clone());
        self.read(move |conn| {
            let revision: i64 = conn.query_row(
                "SELECT COALESCE(SUM(revision), 0) FROM team_revisions WHERE space_id = ?1 AND audience IN ('*', ?2)",
                params![space.as_str(), member.as_str()], |row| row.get(0),
            ).map_err(storage)?;
            u64::try_from(revision).map_err(storage)
        }).await
    }

    pub(crate) async fn team_overview(&self, p: &Principal) -> CoreResult<TeamOverview> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let name = tx.query_row("SELECT name FROM spaces WHERE id = ?1", [p.space_id.as_str()], |row| row.get(0))
                .optional().map_err(storage)?.ok_or_else(|| CoreError::NotFound("space".into()))?;
            ensure_lobby(&tx, &p.space_id)?;
            let rooms = {
                let mut stmt = tx.prepare(&format!(
                    "SELECT {ROOM_COLUMNS} FROM team_rooms r WHERE r.space_id = ?1 AND {VISIBLE_ROOM}
                     ORDER BY r.room_key != 'lobby', r.kind != 'channel', r.created_at, r.id"
                )).map_err(storage)?;
                stmt.query_map(params![p.space_id.as_str(), p.member_id.as_str()], room_row).map_err(storage)?
                    .map(|row| row.map(|room| room.room)).collect::<Result<_, _>>().map_err(storage)?
            };
            let view = TeamOverview { name, rooms,
                assistants: assistants(&tx, &p.space_id)?, coordinator_id: coordinator(&tx, &p.space_id)?,
                space_id: p.space_id,
            };
            tx.commit().map_err(storage)?;
            Ok(view)
        }).await
    }

    pub(crate) async fn create_team_channel(
        &self,
        p: &Principal,
        title: &str,
    ) -> CoreResult<TeamRoom> {
        let title = bounded_text("channel name", title, 60)?;
        if title == "大厅" {
            return Err(CoreError::InvalidInput(
                "channel name is already in use".into(),
            ));
        }
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            authorize(&tx, &p, Action::ManageWorkspaces)?;
            let key = format!("channel:{}", title.to_lowercase());
            let room = ensure_room(
                &tx,
                &p.space_id,
                NewRoom {
                    kind: TeamRoomKind::Channel,
                    key: &key,
                    title: &title,
                    owner: None,
                    peer: None,
                    assistant: None,
                },
            )?
            .room;
            tx.commit().map_err(storage)?;
            Ok(room)
        })
        .await
    }

    pub(crate) async fn open_team_direct(
        &self,
        p: &Principal,
        peer: MemberId,
    ) -> CoreResult<TeamRoom> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let target = get_member_in(&tx, &peer)?;
            if target.space_id != p.space_id || !target.is_active() || peer == p.member_id {
                return Err(CoreError::NotFound("direct message recipient".into()));
            }
            let actor = get_member_in(&tx, &p.member_id)?;
            let mut pair = [actor.id.as_str(), peer.as_str()];
            pair.sort_unstable();
            let key = format!("direct:{}:{}", pair[0], pair[1]);
            let room = ensure_room(
                &tx,
                &p.space_id,
                NewRoom {
                    kind: TeamRoomKind::Direct,
                    key: &key,
                    title: &format!("{} · {}", actor.display_name, target.display_name),
                    owner: Some(&actor.id),
                    peer: Some(&peer),
                    assistant: None,
                },
            )?
            .room;
            tx.commit().map_err(storage)?;
            Ok(room)
        })
        .await
    }

    pub(crate) async fn open_team_mira(
        &self,
        p: &Principal,
        assistant_id: Option<String>,
    ) -> CoreResult<TeamRoom> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let profile = assistant_id
                .as_deref()
                .map(|a| active_assistant(&tx, &p.space_id, a))
                .transpose()?;
            let (kind, title, key) = if let Some(profile) = &profile {
                (
                    TeamRoomKind::Assistant,
                    profile.name.as_str(),
                    format!("assistant:{}:{}", p.member_id, profile.id),
                )
            } else {
                (
                    TeamRoomKind::Mira,
                    "Mira Bot",
                    format!("mira:{}", p.member_id),
                )
            };
            let room = ensure_room(
                &tx,
                &p.space_id,
                NewRoom {
                    kind,
                    key: &key,
                    title,
                    owner: Some(&p.member_id),
                    peer: None,
                    assistant: assistant_id.as_deref(),
                },
            )?
            .room;
            tx.commit().map_err(storage)?;
            Ok(room)
        })
        .await
    }

    pub(crate) async fn team_room(&self, p: &Principal, room_id: &str) -> CoreResult<TeamLocation> {
        let (p, room_id) = (p.clone(), room_id.to_owned());
        self.read(move |conn| visible_room(conn, &p, &room_id))
            .await
    }

    pub(crate) async fn team_messages(
        &self,
        p: &Principal,
        room_id: &str,
        thread: Option<String>,
        before: Option<String>,
    ) -> CoreResult<TeamMessagePage> {
        let (p, room_id) = (p.clone(), room_id.to_owned());
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            visible_room(&tx, &p, &room_id)?;
            require_thread(&tx, &room_id, thread.as_deref())?;
            let mut stmt = tx
                .prepare(&format!(
                    "SELECT {MESSAGE_COLUMNS} FROM team_messages m WHERE m.room_id = ?1
                 AND m.thread_id IS ?2 AND (?3 IS NULL OR m.id < ?3) ORDER BY m.id DESC LIMIT ?4"
                ))
                .map_err(storage)?;
            let mut messages = stmt
                .query_map(params![room_id, thread, before, PAGE_SIZE + 1], message_row)
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            let older_before = if messages.len() > PAGE_SIZE as usize {
                messages.pop();
                messages.last().map(|m| m.id.clone())
            } else {
                None
            };
            messages.reverse();
            Ok(TeamMessagePage {
                messages,
                older_before,
            })
        })
        .await
    }

    pub(crate) async fn post_team_message(
        &self,
        p: &Principal,
        room_id: &str,
        mut request: PostTeamMessage,
        bot: Option<ResolvedBot>,
    ) -> CoreResult<(TeamMessage, Option<TeamPostAction>)> {
        request.text = bounded_text("message", &request.text, 16_000)?;
        if request
            .client_ref
            .as_ref()
            .is_some_and(|key| uuid::Uuid::parse_str(key).is_err())
        {
            return Err(CoreError::InvalidInput(
                "message client_ref must be a UUID".into(),
            ));
        }
        let request_json = serde_json::to_string(&request).map_err(storage)?;
        let (p, room_id) = (p.clone(), room_id.to_owned());
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let room = visible_room(&tx, &p, &room_id)?;
            require_thread(&tx, &room_id, request.thread_id.as_deref())?;
            if let Some(key) = &request.client_ref {
                let existing: Option<(String, String)> = tx.query_row(
                    "SELECT id, request_json FROM team_messages WHERE room_id = ?1 AND member_id = ?2 AND client_ref = ?3",
                    params![room_id, p.member_id.as_str(), key], |row| Ok((row.get(0)?, row.get(1)?)),
                ).optional().map_err(storage)?;
                if let Some((id, old)) = existing {
                    if old != request_json {
                        return Err(CoreError::InvalidInput("message client_ref is already in use".into()));
                    }
                    return Ok((message_by_id(&tx, &id)?, None));
                }
            }
            let continuation = if request.bot.is_none() && request.session_id.is_none()
                && !request.text.starts_with('@') && let Some(thread) = request.thread_id.as_deref()
            {
                super::team_tasks::queue_topic_reply(&tx, &room_id, thread, &p.member_id, &request.text)?
            } else { None };
            let bot = if continuation.is_some() { None } else { bot };
            if let Some(assistant) = bot.as_ref().and_then(|bot| bot.assistant_id.as_deref()) {
                active_assistant(&tx, &p.space_id, assistant)?;
            }
            let member = get_member_in(&tx, &p.member_id)?;
            let message = append_message(&tx, &room, NewMessage {
                thread: request.thread_id.as_deref(), speaker: TeamSpeaker::Member, name: &member.display_name,
                member_id: Some(&member.id), assistant_id: None, text: &request.text,
                session_id: request.session_id.as_ref(),
            })?;
            if let Some(key) = request.client_ref {
                tx.execute(
                    "UPDATE team_messages SET client_ref=?2, request_json=?3 WHERE id=?1",
                    params![message.id, key, request_json],
                ).map_err(storage)?;
            }
            let mut action = continuation.map(TeamPostAction::ContinueTask);
            if let Some(bot) = bot {
                queue_bot_request(&tx, &message.id, bot)?;
                action = Some(TeamPostAction::RequestBot);
            }
            tx.commit().map_err(storage)?;
            Ok((message, action))
        }).await
    }

    pub(crate) async fn update_team_assistant(
        &self,
        p: &Principal,
        assistant_id: Option<String>,
        request: SaveTeamAssistant,
    ) -> CoreResult<TeamAssistant> {
        let name = bounded_text("assistant name", &request.name, 50)?;
        if name.eq_ignore_ascii_case("mira bot")
            || name.contains('@')
            || name.chars().any(char::is_control)
        {
            return Err(CoreError::InvalidInput(
                "choose a distinct assistant name without @".into(),
            ));
        }
        let description = bounded_text("assistant job description", &request.description, 500)?;
        let instructions = if request.instructions.trim().is_empty() {
            String::new()
        } else {
            bounded_text("assistant instructions", &request.instructions, 12_000)?
        };
        let model = request
            .model
            .as_deref()
            .map(|model| bounded_text("model", model, 200))
            .transpose()?;
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::ManageWorkspaces)?;
            if let Some(workspace) = &request.workspace_id {
                let same_space: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM workspaces WHERE id=?1 AND space_id=?2)",
                    params![workspace.as_str(), p.space_id.as_str()], |r| r.get(0),
                ).map_err(storage)?;
                if !same_space { return Err(CoreError::NotFound("assistant workspace".into())); }
            }
            let is_new = assistant_id.is_none();
            let assistant_id = assistant_id.unwrap_or_else(id);
            if !is_new { active_assistant(&tx, &p.space_id, &assistant_id)?; }
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM team_assistants WHERE space_id=?1 AND name=?2 COLLATE NOCASE
                 AND id<>?3 AND disabled=0)",
                params![p.space_id.as_str(), name, assistant_id], |r| r.get(0),
            ).map_err(storage)?;
            if duplicate { return Err(CoreError::InvalidInput("assistant name is already in use".into())); }
            tx.execute(
                "INSERT INTO team_assistants(id, space_id, name, description, instructions, harness_id, model, workspace_id)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
                 ON CONFLICT(id) DO UPDATE SET name=excluded.name, description=excluded.description,
                 instructions=excluded.instructions, harness_id=excluded.harness_id,
                 model=excluded.model, workspace_id=excluded.workspace_id",
                params![assistant_id, p.space_id.as_str(), name, description, instructions,
                    request.harness_id, model, request.workspace_id.as_ref().map(WorkspaceId::as_str)],
            ).map_err(storage)?;
            tx.execute("UPDATE team_rooms SET title=?2 WHERE assistant_id=?1", params![assistant_id, name]).map_err(storage)?;
            bump_space(&tx, &p.space_id)?;
            let profile = active_assistant(&tx, &p.space_id, &assistant_id)?;
            tx.commit().map_err(storage)?;
            Ok(profile)
        }).await
    }

    pub(crate) async fn deactivate_team_assistant(
        &self,
        p: &Principal,
        assistant_id: String,
    ) -> CoreResult<()> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::ManageWorkspaces)?;
            active_assistant(&tx, &p.space_id, &assistant_id)?;
            tx.execute("UPDATE team_assistants SET disabled=1 WHERE id=?1", [&assistant_id]).map_err(storage)?;
            tx.execute(
                "UPDATE team_settings SET coordinator_id=NULL WHERE space_id=?1 AND coordinator_id=?2",
                params![p.space_id.as_str(), assistant_id],
            ).map_err(storage)?;
            bump_space(&tx, &p.space_id)?;
            tx.commit().map_err(storage)
        }).await
    }

    pub(crate) async fn set_team_coordinator(
        &self,
        p: &Principal,
        assistant_id: Option<String>,
    ) -> CoreResult<()> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            authorize(&tx, &p, Action::ManageWorkspaces)?;
            if let Some(id) = &assistant_id {
                active_assistant(&tx, &p.space_id, id)?;
            }
            tx.execute(
                "INSERT INTO team_settings(space_id, coordinator_id) VALUES(?1,?2)
                 ON CONFLICT(space_id) DO UPDATE SET coordinator_id=excluded.coordinator_id",
                params![p.space_id.as_str(), assistant_id],
            )
            .map_err(storage)?;
            bump_space(&tx, &p.space_id)?;
            tx.commit().map_err(storage)
        })
        .await
    }

    pub(crate) async fn team_roster(
        &self,
        space: &SpaceId,
    ) -> CoreResult<(Vec<TeamAssistant>, Option<String>)> {
        let space = space.clone();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            Ok((assistants(&tx, &space)?, coordinator(&tx, &space)?))
        })
        .await
    }
}

pub(super) fn task_member(
    conn: &Connection,
    space: &SpaceId,
    member: &MemberId,
) -> CoreResult<MemberRecord> {
    let member = get_member_in(conn, member)?;
    if &member.space_id != space || !member.is_active() || !member.role.can(Action::PromptSession) {
        return Err(CoreError::Forbidden(
            "the requester no longer has permission to run a session".into(),
        ));
    }
    Ok(member)
}
