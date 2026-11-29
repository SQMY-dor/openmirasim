//! Durable dispatch requests and assistant task turns.

use super::team::{
    MESSAGE_COLUMNS, NewMessage, TeamLocation, VISIBLE_ROOM, append_message, authorize,
    bounded_text, bump_room, id, message_by_id, message_row, room_by_id, task_member, visible_room,
};
use super::{Db, enum_str, from_json, parse_enum, storage};
use om_core::auth::{Action, Principal};
use om_core::ids::{MemberId, SessionId, SpaceId};
use om_core::team::{
    TeamAssistant, TeamBotMode, TeamMessage, TeamRoomKind, TeamSpeaker, TeamTask, TeamTaskStatus,
};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

pub(super) const TASK_COLUMNS: &str =
    "t.id, t.room_id, t.thread_id, t.title, t.assistant_id, t.assistant_name,
     t.requester_id, t.session_id, t.status, t.result, t.archived, t.created_at, t.updated_at";
const TASKS_LIMIT: u32 = 250;

#[derive(Clone)]
pub(crate) struct BotRequest {
    pub message: TeamMessage,
    pub room: TeamLocation,
    pub requester: MemberId,
    pub mode: TeamBotMode,
    pub assistant_id: Option<String>,
    pub text: String,
}

impl BotRequest {
    pub(crate) fn thread_id(&self) -> &str {
        self.message
            .thread_id
            .as_deref()
            .unwrap_or(&self.message.id)
    }
}

pub(crate) struct PlannedTask {
    pub profile: TeamAssistant,
    pub title: String,
    pub instruction: String,
}

pub(crate) struct TaskInput {
    pub task: TeamTask,
    pub room: TeamLocation,
    pub profile: TeamAssistant,
    pub id: String,
    pub text: String,
}

pub(super) fn task_row(row: &Row<'_>) -> rusqlite::Result<TeamTask> {
    Ok(TeamTask {
        id: row.get(0)?,
        room_id: row.get(1)?,
        thread_id: row.get(2)?,
        title: row.get(3)?,
        assistant_id: row.get(4)?,
        assistant_name: row.get(5)?,
        requester_id: MemberId(row.get(6)?),
        session_id: row.get::<_, Option<String>>(7)?.map(SessionId),
        status: parse_enum(8, &row.get::<_, String>(8)?)?,
        result: row.get(9)?,
        archived: row.get(10)?,
        created_at: row.get(11)?,
        updated_at: row.get(12)?,
    })
}

fn task_by_id(conn: &Connection, task_id: &str) -> CoreResult<TeamTask> {
    conn.query_row(
        &format!("SELECT {TASK_COLUMNS} FROM team_tasks t WHERE t.id = ?1"),
        [task_id],
        task_row,
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("assistant task".into()))
}

fn requester_task(
    conn: &Connection,
    p: &Principal,
    task_id: &str,
) -> CoreResult<(TeamTask, TeamLocation)> {
    let task = task_by_id(conn, task_id)?;
    let room = visible_room(conn, p, &task.room_id)?;
    if task.requester_id != p.member_id {
        return Err(CoreError::Forbidden(
            "only the requester can change this task".into(),
        ));
    }
    Ok((task, room))
}

fn push_input(conn: &Connection, task_id: &str, text: &str) -> CoreResult<()> {
    conn.execute(
        "INSERT INTO team_task_inputs(id, task_id, text, state) VALUES(?1,?2,?3,'queued')",
        params![id(), task_id, text],
    )
    .map_err(storage)?;
    Ok(())
}

fn continue_task(conn: &Connection, task_id: &str, text: &str) -> CoreResult<()> {
    let pending: u32 = conn
        .query_row(
            "SELECT COUNT(*) FROM team_task_inputs WHERE task_id=?1 AND state='queued'",
            [task_id],
            |r| r.get(0),
        )
        .map_err(storage)?;
    if pending >= 20 {
        return Err(CoreError::LimitExceeded(
            "too many queued follow-ups".into(),
        ));
    }
    push_input(conn, task_id, text)?;
    conn.execute(
        "UPDATE team_tasks SET updated_at=?2, status=CASE WHEN status IN ('completed','failed')
         THEN 'queued' ELSE status END WHERE id=?1",
        params![task_id, now_ms()],
    )
    .map_err(storage)?;
    Ok(())
}

/// A task's own topic is unambiguous. The original discussion can continue
/// the task too when the requester has exactly one task there.
pub(super) fn queue_topic_reply(
    conn: &Connection,
    room_id: &str,
    thread_id: &str,
    member: &MemberId,
    text: &str,
) -> CoreResult<Option<String>> {
    let mut stmt = conn
        .prepare(
            "SELECT id, thread_id=?3 FROM team_tasks
         WHERE room_id=?1 AND requester_id=?2 AND archived=0
         AND (thread_id=?3 OR origin_thread_id=?3)
         ORDER BY thread_id=?3 DESC LIMIT 2",
        )
        .map_err(storage)?;
    let candidates = stmt
        .query_map(params![room_id, member.as_str(), thread_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })
        .map_err(storage)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(storage)?;
    let task = match candidates.as_slice() {
        [(id, _)] | [(id, true), (_, false)] => id,
        _ => return Ok(None),
    };
    continue_task(conn, task, text)?;
    Ok(Some(task.clone()))
}

fn append_task_result(
    conn: &Connection,
    room: &TeamLocation,
    task: &TeamTask,
    speaker: TeamSpeaker,
    text: &str,
) -> CoreResult<()> {
    let origin: String = conn
        .query_row(
            "SELECT origin_thread_id FROM team_tasks WHERE id=?1",
            [&task.id],
            |row| row.get(0),
        )
        .map_err(storage)?;
    for thread in [
        Some(task.thread_id.as_str()),
        (origin != task.thread_id).then_some(origin.as_str()),
    ]
    .into_iter()
    .flatten()
    {
        append_message(
            conn,
            room,
            NewMessage {
                thread: Some(thread),
                speaker,
                name: if speaker == TeamSpeaker::Mira {
                    "Mira Bot"
                } else {
                    &task.assistant_name
                },
                assistant_id: (speaker == TeamSpeaker::Assistant)
                    .then_some(task.assistant_id.as_str()),
                member_id: None,
                text,
                session_id: task.session_id.as_ref(),
            },
        )?;
    }
    Ok(())
}

impl Db {
    pub(crate) async fn claim_bot_request(
        &self,
        message_id: String,
    ) -> CoreResult<Option<BotRequest>> {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let changed: Option<(TeamBotMode, Option<String>, String)> = tx.query_row(
                "UPDATE team_bot_requests SET state='running' WHERE message_id=?1 AND state='queued'
                 RETURNING mode, assistant_id, text",
                [&message_id], |r| Ok((parse_enum(0, &r.get::<_, String>(0)?)?, r.get(1)?, r.get(2)?)),
            ).optional().map_err(storage)?;
            let Some((mode, assistant_id, text)) = changed else { return Ok(None); };
            let message = message_by_id(&tx, &message_id)?;
            let room = room_by_id(&tx, &message.room_id)?;
            let requester = message.member_id.clone().ok_or_else(|| CoreError::Storage("bot request has no requester".into()))?;
            tx.commit().map_err(storage)?;
            Ok(Some(BotRequest { message, room, requester, mode, assistant_id, text }))
        }).await
    }

    pub(crate) async fn team_bot_context(
        &self,
        request: &BotRequest,
    ) -> CoreResult<Vec<TeamMessage>> {
        let room = request.message.room_id.clone();
        let thread = request.message.thread_id.clone();
        let message = request.message.id.clone();
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {MESSAGE_COLUMNS} FROM team_messages m
                 WHERE m.room_id=?1 AND (m.thread_id IS ?2 OR m.id=?2) AND m.id < ?3
                 ORDER BY m.id DESC LIMIT 10"
                ))
                .map_err(storage)?;
            let mut messages = stmt
                .query_map(params![room, thread, message], message_row)
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            messages.reverse();
            Ok(messages)
        })
        .await
    }

    pub(crate) async fn team_require_requester(
        &self,
        space: &SpaceId,
        member: &MemberId,
    ) -> CoreResult<()> {
        let (space, member) = (space.clone(), member.clone());
        self.read(move |conn| task_member(conn, &space, &member).map(|_| ()))
            .await
    }

    pub(crate) async fn finish_bot_request(
        &self,
        request: BotRequest,
        speaker: Option<TeamAssistant>,
        reply: String,
        tasks: Vec<PlannedTask>,
    ) -> CoreResult<Vec<String>> {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let changed = tx.execute(
                "UPDATE team_bot_requests SET state='done' WHERE message_id=?1 AND state='running'",
                [&request.message.id],
            ).map_err(storage)?;
            if changed == 0 { return Ok(Vec::new()); }
            if !tasks.is_empty() { task_member(&tx, &request.room.space_id, &request.requester)?; }
            let origin = request.thread_id();
            let occupied: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM team_tasks WHERE room_id=?1 AND (origin_thread_id=?2 OR thread_id=?2))",
                params![request.message.room_id, origin], |r| r.get(0),
            ).map_err(storage)?;
            let separate_topics = occupied || tasks.len() > 1;
            let mut ids = Vec::with_capacity(tasks.len());
            for task in tasks {
                let active: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM team_assistants WHERE id=?1 AND space_id=?2 AND disabled=0)",
                    params![task.profile.id, request.room.space_id.as_str()], |r| r.get(0),
                ).map_err(storage)?;
                if !active { return Err(CoreError::NotFound("assistant".into())); }
                let task_id = id();
                let snapshot = serde_json::to_string(&task.profile).map_err(storage)?;
                let topic = if separate_topics {
                    append_message(&tx, &request.room, NewMessage {
                        thread: None, speaker: TeamSpeaker::Mira, name: "Mira Bot", member_id: None,
                        assistant_id: None, text: &format!("{} · {}", task.profile.name, task.title),
                        session_id: None,
                    })?.id
                } else { origin.to_owned() };
                tx.execute(
                    "INSERT INTO team_tasks(id, room_id, thread_id, origin_thread_id, requester_id, assistant_id,
                     assistant_name, profile_json, title, status, created_at, updated_at, request_message_id)
                     VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,'queued',?10,?10,?11)",
                    params![task_id, request.message.room_id, topic, origin, request.requester.as_str(),
                        task.profile.id, task.profile.name, snapshot, task.title, now_ms(), request.message.id],
                ).map_err(storage)?;
                push_input(&tx, &task_id, &task.instruction)?;
                ids.push(task_id);
            }
            let name = speaker.as_ref().map_or("Mira Bot", |s| s.name.as_str());
            let direct_chat = request.mode == TeamBotMode::Chat
                && matches!(request.room.room.kind, TeamRoomKind::Mira | TeamRoomKind::Assistant);
            append_message(&tx, &request.room, NewMessage {
                thread: if direct_chat { request.message.thread_id.as_deref() } else { Some(request.thread_id()) },
                speaker: if speaker.is_some() { TeamSpeaker::Assistant } else { TeamSpeaker::Mira },
                name, member_id: None, assistant_id: speaker.as_ref().map(|s| s.id.as_str()),
                text: &reply, session_id: None,
            })?;
            tx.commit().map_err(storage)?;
            Ok(ids)
        }).await
    }

    pub(crate) async fn team_tasks(&self, p: &Principal) -> CoreResult<Vec<TeamTask>> {
        let p = p.clone();
        self.read(move |conn| {
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {TASK_COLUMNS} FROM team_tasks t JOIN team_rooms r ON r.id=t.room_id
                 WHERE r.space_id=?1 AND {VISIBLE_ROOM}
                 ORDER BY t.archived, t.updated_at DESC, t.id DESC LIMIT ?3"
                ))
                .map_err(storage)?;
            stmt.query_map(
                params![p.space_id.as_str(), p.member_id.as_str(), TASKS_LIMIT],
                task_row,
            )
            .map_err(storage)?
            .collect::<Result<_, _>>()
            .map_err(storage)
        })
        .await
    }

    pub(crate) async fn append_team_task_input(
        &self,
        p: &Principal,
        task_id: String,
        text: &str,
    ) -> CoreResult<TeamTask> {
        let text = bounded_text("follow-up", text, 16_000)?;
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let (task, room) = requester_task(&tx, &p, &task_id)?;
            if task.archived {
                return Err(CoreError::InvalidInput(
                    "restore the task before continuing it".into(),
                ));
            }
            let author = task_member(&tx, &p.space_id, &p.member_id)?;
            append_message(
                &tx,
                &room,
                NewMessage {
                    thread: Some(&task.thread_id),
                    speaker: TeamSpeaker::Member,
                    name: &author.display_name,
                    member_id: Some(&author.id),
                    assistant_id: None,
                    text: &text,
                    session_id: None,
                },
            )?;
            continue_task(&tx, &task_id, &text)?;
            let updated = task_by_id(&tx, &task_id)?;
            tx.commit().map_err(storage)?;
            Ok(updated)
        })
        .await
    }

    pub(crate) async fn archive_team_task(
        &self,
        p: &Principal,
        task_id: String,
        archived: bool,
    ) -> CoreResult<TeamTask> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let (task, room) = requester_task(&tx, &p, &task_id)?;
            if archived && !task.status.finished() {
                return Err(CoreError::InvalidInput(
                    "only a settled task can be archived".into(),
                ));
            }
            tx.execute(
                "UPDATE team_tasks SET archived=?2, updated_at=?3 WHERE id=?1",
                params![task_id, archived, now_ms()],
            )
            .map_err(storage)?;
            bump_room(&tx, &room)?;
            let updated = task_by_id(&tx, &task_id)?;
            tx.commit().map_err(storage)?;
            Ok(updated)
        })
        .await
    }

    pub(crate) async fn claim_team_task_input(
        &self,
        task_id: &str,
    ) -> CoreResult<Option<TaskInput>> {
        let task_id = task_id.to_owned();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let next: Option<(String, String)> = tx.query_row(
                "UPDATE team_task_inputs SET state='running' WHERE id=(
                    SELECT i.id FROM team_task_inputs i JOIN team_tasks t ON t.id=i.task_id
                    WHERE i.task_id=?1 AND i.state='queued' AND t.archived=0
                    AND NOT EXISTS (SELECT 1 FROM team_task_inputs other WHERE other.task_id=?1 AND other.state='running')
                    ORDER BY i.id LIMIT 1
                 ) RETURNING id, text",
                [&task_id], |r| Ok((r.get(0)?, r.get(1)?)),
            ).optional().map_err(storage)?;
            let Some((input_id, text)) = next else { return Ok(None); };
            tx.execute("UPDATE team_tasks SET status='running', updated_at=?2 WHERE id=?1", params![task_id, now_ms()])
                .map_err(storage)?;
            let task = task_by_id(&tx, &task_id)?;
            let room = room_by_id(&tx, &task.room_id)?;
            let profile = tx.query_row(
                "SELECT profile_json FROM team_tasks WHERE id=?1", [&task_id],
                |r| from_json(0, &r.get::<_,String>(0)?),
            ).map_err(storage)?;
            bump_room(&tx, &room)?;
            tx.commit().map_err(storage)?;
            Ok(Some(TaskInput { task, room, profile, id: input_id, text }))
        }).await
    }

    pub(crate) async fn team_bind_task_session(
        &self,
        task: &TeamTask,
        session_id: &SessionId,
    ) -> CoreResult<()> {
        let (id, session, room) = (task.id.clone(), session_id.clone(), task.room_id.clone());
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            tx.execute(
                "UPDATE team_tasks SET session_id=?2, updated_at=?3 WHERE id=?1",
                params![id, session.as_str(), now_ms()],
            )
            .map_err(storage)?;
            bump_room(&tx, &room_by_id(&tx, &room)?)?;
            tx.commit().map_err(storage)
        })
        .await
    }

    pub(crate) async fn team_task_waiting(&self, task: &TeamTask, waiting: bool) -> CoreResult<()> {
        let (task, room) = (task.id.clone(), task.room_id.clone());
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let state = if waiting { "waiting" } else { "running" };
            let changed = tx
                .execute(
                    "UPDATE team_tasks SET status=?2, updated_at=?3
                 WHERE id=?1 AND status IN ('running','waiting') AND status <> ?2",
                    params![task, state, now_ms()],
                )
                .map_err(storage)?;
            if changed > 0 {
                bump_room(&tx, &room_by_id(&tx, &room)?)?;
            }
            tx.commit().map_err(storage)
        })
        .await
    }

    pub(crate) async fn finish_team_task_input(
        &self,
        input: TaskInput,
        outcome: Result<String, String>,
    ) -> CoreResult<()> {
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            let changed = tx.execute(
                "UPDATE team_task_inputs SET state='done' WHERE id=?1 AND task_id=?2 AND state='running'",
                params![input.id, input.task.id],
            ).map_err(storage)?;
            if changed == 0 { return Ok(()); }
            let (status, text) = match outcome {
                Ok(text) => (TeamTaskStatus::Completed, text),
                Err(text) => (TeamTaskStatus::Failed, text),
            };
            tx.execute(
                "UPDATE team_tasks SET status=CASE WHEN EXISTS(
                    SELECT 1 FROM team_task_inputs WHERE task_id=?1 AND state='queued'
                 ) THEN 'queued' ELSE ?2 END, result=?3, updated_at=?4 WHERE id=?1",
                params![input.task.id, enum_str(&status), text, now_ms()],
            ).map_err(storage)?;
            let linked_task = task_by_id(&tx, &input.task.id)?;
            append_task_result(&tx, &input.room, &linked_task, TeamSpeaker::Assistant, &text)?;
            tx.commit().map_err(storage)
        }).await
    }

    pub(crate) async fn recover_team_work(&self) -> CoreResult<()> {
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let message_ids = {
                let mut stmt = tx
                    .prepare("SELECT message_id FROM team_bot_requests WHERE state <> 'done'")
                    .map_err(storage)?;
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?
            };
            let task_ids = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id FROM team_tasks WHERE status IN ('queued','running','waiting')",
                    )
                    .map_err(storage)?;
                stmt.query_map([], |r| r.get::<_, String>(0))
                    .map_err(storage)?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(storage)?
            };
            tx.execute(
                "UPDATE team_bot_requests SET state='done' WHERE state <> 'done'",
                [],
            )
            .map_err(storage)?;
            // Without a bound session no input could have been submitted. Keep
            // that handoff for the requester's next explicit continuation.
            tx.execute(
                "UPDATE team_task_inputs SET state=CASE WHEN EXISTS (
                   SELECT 1 FROM team_tasks t WHERE t.id=team_task_inputs.task_id AND t.session_id IS NULL
                 ) THEN 'queued' ELSE 'done' END WHERE state <> 'done'",
                [],
            )
            .map_err(storage)?;
            let interrupted = "服务重启时工作中断。可以在原话题继续交代。";
            for message_id in message_ids {
                let message = message_by_id(&tx, &message_id)?;
                let room = room_by_id(&tx, &message.room_id)?;
                append_message(
                    &tx,
                    &room,
                    NewMessage {
                        thread: Some(message.thread_id.as_deref().unwrap_or(&message.id)),
                        speaker: TeamSpeaker::Mira,
                        name: "Mira Bot",
                        member_id: None,
                        assistant_id: None,
                        text: "服务重启时派活中断。可以重新交代。",
                        session_id: None,
                    },
                )?;
            }
            for task_id in task_ids {
                let task = task_by_id(&tx, &task_id)?;
                tx.execute(
                    "UPDATE team_tasks SET status='failed', result=?2, updated_at=?3 WHERE id=?1",
                    params![task.id, interrupted, now_ms()],
                )
                .map_err(storage)?;
                let room = room_by_id(&tx, &task.room_id)?;
                append_task_result(&tx, &room, &task, TeamSpeaker::Mira, interrupted)?;
            }
            tx.commit().map_err(storage)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;
    use crate::db::team::ResolvedBot;
    use om_core::team::{PostTeamMessage, SaveTeamAssistant};

    #[tokio::test]
    async fn restarting_before_session_binding_preserves_the_original_handoff() {
        let temp = tempfile::tempdir().unwrap();
        let db = Db::open(temp.path().join("recovery.sqlite")).unwrap();
        let space = db.ensure_space("Team").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, token) = auth
            .bootstrap_owner(&space, "Owner", "test")
            .await
            .unwrap()
            .unwrap();
        let actor = auth.authenticate(&token.secret).await.unwrap();
        let room = db.team_overview(&actor).await.unwrap().rooms[0].id.clone();
        let profile = db
            .update_team_assistant(
                &actor,
                None,
                SaveTeamAssistant {
                    name: "Worker".into(),
                    description: "Writes notes".into(),
                    instructions: String::new(),
                    harness_id: "mock".into(),
                    model: None,
                    workspace_id: None,
                },
            )
            .await
            .unwrap();
        let (message, _) = db
            .post_team_message(
                &actor,
                &room,
                PostTeamMessage {
                    text: "Write the original note".into(),
                    thread_id: None,
                    client_ref: None,
                    bot: None,
                    session_id: None,
                },
                Some(ResolvedBot {
                    mode: TeamBotMode::Delegate,
                    assistant_id: Some(profile.id.clone()),
                    text: "Write the original note".into(),
                }),
            )
            .await
            .unwrap();
        let request = db.claim_bot_request(message.id).await.unwrap().unwrap();
        let tasks = db
            .finish_bot_request(
                request,
                None,
                "Queued".into(),
                vec![PlannedTask {
                    profile,
                    title: "Note".into(),
                    instruction: "Write the original note".into(),
                }],
            )
            .await
            .unwrap();
        let prior = db.claim_team_task_input(&tasks[0]).await.unwrap().unwrap();
        assert!(prior.task.session_id.is_none());
        db.recover_team_work().await.unwrap();
        assert_eq!(
            db.team_tasks(&actor).await.unwrap()[0].status,
            TeamTaskStatus::Failed
        );
        db.append_team_task_input(&actor, tasks[0].clone(), "Continue")
            .await
            .unwrap();
        let resumed = db.claim_team_task_input(&tasks[0]).await.unwrap().unwrap();
        assert_eq!(resumed.id, prior.id);
        assert_eq!(resumed.text, "Write the original note");
    }
}
