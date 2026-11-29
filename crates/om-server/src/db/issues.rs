use super::team::{
    NewMessage, ResolvedBot, active_assistant, append_message, assistants, authorize, bounded_text,
    bump_space, ensure_lobby, message_by_id, queue_bot_request, visible_room,
};
use super::team_tasks::{TASK_COLUMNS, task_row};
use super::{Db, enum_str, from_json, parse_enum, storage};
use om_core::auth::{Action, Principal};
use om_core::ids::{MemberId, SessionId, SpaceId, TurnId};
use om_core::issues::{
    DelegateSpaceIssue, IssueDelegation, IssuePage, IssueReference, IssueSource, IssueStatus,
    IssueSummary, NewSpaceIssue, SpaceIssue, UpdateSpaceIssue,
};
use om_core::team::{TeamBotMode, TeamSpeaker, TeamTask};
use om_core::{CoreError, CoreResult, now_ms};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

const SUMMARY: &str =
    "number, title, status, assignee_id, due_date, created_by, updated_at, version";
const PAGE: u32 = 40;
const PUBLIC_SESSIONS: &str = "FROM sessions s LEFT JOIN session_access a ON a.session_id=s.id
    WHERE s.space_id=?1 AND COALESCE(a.private,0)=0";

fn summary_row(row: &Row<'_>) -> rusqlite::Result<IssueSummary> {
    Ok(IssueSummary {
        number: row.get(0)?,
        title: row.get(1)?,
        status: parse_enum(2, &row.get::<_, String>(2)?)?,
        assignee_id: row.get::<_, Option<String>>(3)?.map(MemberId),
        due_date: row.get(4)?,
        created_by: MemberId(row.get(5)?),
        updated_at: row.get(6)?,
        version: row.get(7)?,
    })
}

struct StoredIssue {
    summary: IssueSummary,
    body: String,
    source: Option<IssueSource>,
    dispatch: Option<String>,
}

fn stored_issue(conn: &Connection, space: &SpaceId, number: u32) -> CoreResult<StoredIssue> {
    conn.query_row(
        &format!(
            "SELECT {SUMMARY}, body, source_json, dispatch_message_id FROM space_issues
                  WHERE space_id=?1 AND number=?2"
        ),
        params![space.as_str(), number],
        |r| {
            Ok(StoredIssue {
                summary: summary_row(r)?,
                body: r.get(8)?,
                source: r
                    .get::<_, Option<String>>(9)?
                    .map(|v| from_json(9, &v))
                    .transpose()?,
                dispatch: r.get(10)?,
            })
        },
    )
    .optional()
    .map_err(storage)?
    .ok_or_else(|| CoreError::NotFound("事项".into()))
}

/// Only materialize information a member of the entire space may see. The same
/// predicate applies even when the author happens to own a private conversation.
fn resolve_source(
    conn: &Connection,
    space: &SpaceId,
    source: &IssueSource,
) -> CoreResult<Option<IssueReference>> {
    let label_and_thread = match source {
        IssueSource::Session {
            session_id,
            turn_id,
        } => conn
            .query_row(
                &format!(
                    "SELECT COALESCE(NULLIF(json_extract(s.config,'$.title'),''),'工作会话')
                 {PUBLIC_SESSIONS} AND s.id=?2 AND (?3 IS NULL OR EXISTS (
                   SELECT 1 FROM events e WHERE e.session_id=s.id AND e.type='prompt_submitted'
                     AND json_extract(e.payload,'$.turn_id')=?3))"
                ),
                params![
                    space.as_str(),
                    session_id.as_str(),
                    turn_id.as_ref().map(TurnId::as_str)
                ],
                |r| Ok((r.get(0)?, None)),
            )
            .optional(),
        IssueSource::Message {
            room_id,
            message_id,
        } => conn
            .query_row(
                "SELECT r.title, COALESCE(m.thread_id,m.id) FROM team_rooms r
             JOIN team_messages m ON m.room_id=r.id WHERE r.space_id=?1 AND r.kind='channel'
             AND r.id=?2 AND m.id=?3",
                params![space.as_str(), room_id, message_id],
                |r| Ok((r.get(0)?, Some(r.get(1)?))),
            )
            .optional(),
    }
    .map_err(storage)?;
    Ok(label_and_thread.map(|(label, thread_id)| IssueReference {
        source: source.clone(),
        label,
        thread_id,
    }))
}

fn delegation(conn: &Connection, space: &SpaceId, message: &str) -> CoreResult<IssueDelegation> {
    let (room_id, done): (String, bool) = conn.query_row(
        "SELECT m.room_id, b.state='done' FROM team_bot_requests b JOIN team_messages m ON m.id=b.message_id
         JOIN team_rooms r ON r.id=m.room_id WHERE r.space_id=?1 AND r.kind='channel' AND b.message_id=?2",
        params![space.as_str(), message], |r| Ok((r.get(0)?, r.get(1)?)),
    ).map_err(storage)?;
    let mut stmt = conn
        .prepare(&format!(
            "SELECT {TASK_COLUMNS} FROM team_tasks t
        WHERE t.request_message_id=?1 AND t.room_id=?2 ORDER BY t.id"
        ))
        .map_err(storage)?;
    let tasks = stmt
        .query_map(params![message, room_id], task_row)
        .map_err(storage)?
        .collect::<Result<Vec<TeamTask>, _>>()
        .map_err(storage)?;
    Ok(IssueDelegation {
        room_id,
        message_id: message.to_owned(),
        unstarted: done && tasks.is_empty(),
        tasks,
    })
}

impl StoredIssue {
    fn view(self, conn: &Connection, space: &SpaceId) -> CoreResult<SpaceIssue> {
        let source = match &self.source {
            Some(source) => resolve_source(conn, space, source)?,
            None => None,
        };
        Ok(SpaceIssue {
            summary: self.summary,
            body: self.body,
            source_unavailable: self.source.is_some() && source.is_none(),
            source,
            delegation: self
                .dispatch
                .as_deref()
                .map(|id| delegation(conn, space, id))
                .transpose()?,
        })
    }
}

fn check_assignee(conn: &Connection, space: &SpaceId, member: Option<&MemberId>) -> CoreResult<()> {
    if let Some(member) = member {
        let eligible: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM members WHERE space_id=?1 AND id=?2
             AND disabled_at IS NULL AND role<>'viewer')",
                params![space.as_str(), member.as_str()],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !eligible {
            return Err(CoreError::InvalidInput(
                "负责人必须是本空间可处理事项的成员".into(),
            ));
        }
    }
    Ok(())
}

fn check_due(conn: &Connection, due: Option<&str>) -> CoreResult<()> {
    if let Some(due) = due {
        let valid: bool = conn
            .query_row(
                "SELECT ?1 GLOB '[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
             AND substr(?1,1,4)<>'0000' AND date(?1,'+0 days') IS ?1",
                [due],
                |r| r.get(0),
            )
            .map_err(storage)?;
        if !valid {
            return Err(CoreError::InvalidInput(
                "截止日期无效，请使用 YYYY-MM-DD".into(),
            ));
        }
    }
    Ok(())
}

fn body_text(value: &str) -> CoreResult<String> {
    let body = value.trim();
    if body.chars().take(8001).count() > 8000 {
        return Err(CoreError::InvalidInput("事项说明最多 8000 字".into()));
    }
    Ok(body.to_owned())
}

impl Db {
    pub(crate) async fn list_issues(
        &self,
        p: &Principal,
        mine: bool,
        before: Option<u32>,
    ) -> CoreResult<IssuePage> {
        let p = p.clone();
        self.read(move |conn| {
            authorize(conn, &p, Action::ViewSessions)?;
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT {SUMMARY} FROM space_issues
                 WHERE space_id=?1 AND (?2 IS NULL OR assignee_id=?2) AND (?3 IS NULL OR number<?3)
                 ORDER BY number DESC LIMIT ?4"
                ))
                .map_err(storage)?;
            let mut issues = stmt
                .query_map(
                    params![
                        p.space_id.as_str(),
                        mine.then(|| p.member_id.as_str()),
                        before,
                        PAGE + 1
                    ],
                    summary_row,
                )
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            let more = issues.len() > PAGE as usize;
            issues.truncate(PAGE as usize);
            let next_before = issues.last().filter(|_| more).map(|issue| issue.number);
            Ok(IssuePage {
                issues,
                next_before,
            })
        })
        .await
    }

    pub(crate) async fn issue_source_sessions(&self, p: &Principal) -> CoreResult<Vec<SessionId>> {
        let p = p.clone();
        self.read(move |conn| {
            authorize(conn, &p, Action::ViewSessions)?;
            let mut stmt = conn
                .prepare(&format!(
                    "SELECT s.id {PUBLIC_SESSIONS} ORDER BY s.updated_at DESC"
                ))
                .map_err(storage)?;
            stmt.query_map([p.space_id.as_str()], |r| Ok(SessionId(r.get(0)?)))
                .map_err(storage)?
                .collect::<Result<_, _>>()
                .map_err(storage)
        })
        .await
    }

    pub(crate) async fn space_issue(&self, p: &Principal, number: u32) -> CoreResult<SpaceIssue> {
        let p = p.clone();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            authorize(&tx, &p, Action::ViewSessions)?;
            stored_issue(&tx, &p.space_id, number)?.view(&tx, &p.space_id)
        })
        .await
    }

    pub(crate) async fn create_issue(
        &self,
        p: &Principal,
        req: NewSpaceIssue,
    ) -> CoreResult<SpaceIssue> {
        let p = p.clone();
        let title = bounded_text("事项标题", &req.title, 160)?;
        let body = body_text(&req.body)?;
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            check_assignee(&tx, &p.space_id, req.assignee_id.as_ref())?;
            check_due(&tx, req.due_date.as_deref())?;
            if let Some(source) = &req.source && resolve_source(&tx, &p.space_id, source)?.is_none() {
                return Err(CoreError::NotFound("未找到空间成员可见的来源".into()));
            }
            let source = req.source.as_ref().map(serde_json::to_string).transpose().map_err(storage)?;
            let number = tx.query_row(
                "INSERT INTO space_issues(space_id, number, title, body, status, created_by, assignee_id,
                  due_date, source_json, updated_at)
                 SELECT ?1, COALESCE(MAX(number),0)+1, ?2, ?3, 'open', ?4, ?5, ?6, ?7, ?8
                 FROM space_issues WHERE space_id=?1 RETURNING number",
                params![p.space_id.as_str(), title, body, p.member_id.as_str(), req.assignee_id.as_ref().map(MemberId::as_str),
                    req.due_date, source, now_ms()], |r| r.get::<_, u32>(0),
            ).map_err(storage)?;
            bump_space(&tx, &p.space_id)?;
            let issue = stored_issue(&tx, &p.space_id, number)?.view(&tx, &p.space_id)?;
            tx.commit().map_err(storage)?;
            Ok(issue)
        }).await
    }

    pub(crate) async fn update_issue(
        &self,
        p: &Principal,
        number: u32,
        req: UpdateSpaceIssue,
    ) -> CoreResult<SpaceIssue> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let old = stored_issue(&tx, &p.space_id, number)?;
            if req.expected_version.is_some_and(|version| version != old.summary.version) {
                return Err(CoreError::InvalidInput("事项已更新，请重新打开编辑后保存".into()));
            }
            let title = req.title.map(|value| bounded_text("事项标题", &value, 160)).transpose()?.unwrap_or(old.summary.title);
            let body = req.body.map(|value| body_text(&value)).transpose()?.unwrap_or(old.body);
            if let Some(assignee) = &req.assignee_id {
                check_assignee(&tx, &p.space_id, assignee.as_ref())?;
            }
            if let Some(due) = &req.due_date { check_due(&tx, due.as_deref())?; }
            let assignee = req.assignee_id.unwrap_or(old.summary.assignee_id);
            let due = req.due_date.unwrap_or(old.summary.due_date);
            tx.execute("UPDATE space_issues SET title=?3, body=?4, status=?5, assignee_id=?6,
                        due_date=?7, updated_at=?8, version=version+1 WHERE space_id=?1 AND number=?2",
                params![p.space_id.as_str(), number, title, body, enum_str(&req.status.unwrap_or(old.summary.status)),
                    assignee.as_ref().map(MemberId::as_str), due, now_ms()]).map_err(storage)?;
            bump_space(&tx, &p.space_id)?;
            let issue = stored_issue(&tx, &p.space_id, number)?.view(&tx, &p.space_id)?;
            tx.commit().map_err(storage)?;
            Ok(issue)
        }).await
    }

    pub(crate) async fn delegate_issue(
        &self,
        p: &Principal,
        number: u32,
        req: DelegateSpaceIssue,
    ) -> CoreResult<(SpaceIssue, Option<String>)> {
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).map_err(storage)?;
            authorize(&tx, &p, Action::PromptSession)?;
            let issue = stored_issue(&tx, &p.space_id, number)?.view(&tx, &p.space_id)?;
            if let Some(prior) = &issue.delegation {
                if !prior.unstarted || req.retry_message_id.as_deref() != Some(prior.message_id.as_str()) {
                    return Ok((issue, None));
                }
            } else if req.retry_message_id.is_some() {
                return Err(CoreError::InvalidInput("未找到需要重试的委派".into()));
            }
            if issue.summary.status == IssueStatus::Completed {
                return Err(CoreError::InvalidInput("请先重新打开已完成的事项".into()));
            }
            if let Some(id) = &req.assistant_id {
                active_assistant(&tx, &p.space_id, id)?;
            } else if assistants(&tx, &p.space_id)?.is_empty() {
                return Err(CoreError::InvalidInput("请先在空间中添加助手".into()));
            }
            let mut text = format!("事项 #{} · {}", number, issue.summary.title);
            if !issue.body.is_empty() { text.push_str("\n\n"); text.push_str(&issue.body); }
            let mut session = None;
            let room = match issue.source.as_ref().map(|reference| &reference.source) {
                Some(IssueSource::Message { room_id, message_id }) => {
                    let message = message_by_id(&tx, message_id)?;
                    let excerpt = message.text.chars().take(3000).collect::<String>();
                    text.push_str(&format!("\n\n来源频道消息（供参考）\n{excerpt}"));
                    visible_room(&tx, &p, room_id)?
                }
                other => {
                    if let Some(IssueSource::Session { session_id, turn_id }) = other {
                        session = Some(session_id);
                        text.push_str(&format!("\n\n来源会话 {session_id}"));
                        if let Some(turn) = turn_id { text.push_str(&format!("，轮次 {turn}")); }
                    }
                    ensure_lobby(&tx, &p.space_id)?
                }
            };
            let message = append_message(&tx, &room, NewMessage {
                thread: None, speaker: TeamSpeaker::Member, name: &p.display_name, member_id: Some(&p.member_id),
                assistant_id: None, text: &text, session_id: session,
            })?;
            queue_bot_request(&tx, &message.id, ResolvedBot {
                mode: TeamBotMode::Delegate, assistant_id: req.assistant_id, text,
            })?;
            tx.execute("UPDATE space_issues SET dispatch_message_id=?3, updated_at=?4, version=version+1,
                status=CASE WHEN status='open' THEN 'in_progress' ELSE status END WHERE space_id=?1 AND number=?2",
                params![p.space_id.as_str(), number, message.id, now_ms()]).map_err(storage)?;
            let issue = stored_issue(&tx, &p.space_id, number)?.view(&tx, &p.space_id)?;
            tx.commit().map_err(storage)?;
            Ok((issue, Some(message.id)))
        }).await
    }
}
