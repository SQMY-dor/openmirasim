use super::members::get_member_in;
use super::session_sharing::{APPROVER, CONTROL, VISIBLE};
use super::team::{VISIBLE_ROOM, authorize, bump};
use super::{Db, from_json, storage};
use om_core::attention::{
    AttentionCounts, AttentionCursor, AttentionFilter, AttentionItem, AttentionPage,
    AttentionReceiptState, SetAttentionReceipt,
};
use om_core::auth::{Action, Principal, Role};
use om_core::{CoreError, CoreResult};
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};

// All three operations use the same live sources and visibility checks. A receipt
// for an older revision cannot hide a reopened issue or a subsequent task result.
fn inbox_sql() -> String {
    format!(
        r#"
        WITH approval(ref, subref, id, revision, at, title, context, source) AS (
            SELECT ap.id, NULL, 'approval:' || ap.id, '1', ap.created_at, substr(ap.title,1,250),
                   substr(COALESCE(NULLIF(json_extract(sessions.config,'$.title'),''),'工作会话'),1,180),
                   json_object('kind','approval','session_id',sessions.id,'approval_id',ap.id)
              FROM approvals ap JOIN sessions ON sessions.id=ap.session_id
              LEFT JOIN session_access a ON a.session_id=sessions.id
             WHERE ?3 AND ap.status='pending' AND sessions.space_id=?1
               AND {VISIBLE} AND {CONTROL} AND {APPROVER}
        ), issue(ref, subref, id, revision, at, title, context, source) AS (
            SELECT i.number, NULL, 'issue:' || i.number, CAST(i.version AS TEXT), i.updated_at, i.title,
                   CASE WHEN i.due_date IS NULL THEN '' ELSE '截止 ' || i.due_date END,
                   json_object('kind','issue','number',i.number,'status',i.status)
              FROM space_issues i
             WHERE ?4 AND i.space_id=?1 AND i.assignee_id=?2 AND i.status<>'completed'
        ), turn(ref, subref, id, revision, at, title, context, source) AS (
            SELECT t.session_id, t.turn_id, 'turn:' || t.session_id || '/' || t.turn_id, '1', t.at,
                   substr(COALESCE(NULLIF(json_extract(sessions.config,'$.title'),''),'工作会话'),1,180),
                   substr(COALESCE(json_extract(p.payload,'$.prompt.content[0].text'),
                       json_extract(p.payload,'$.prompt.content[0].name'),''),1,180),
                   json_object('kind','turn','session_id',t.session_id,'turn_id',t.turn_id,'reason',t.reason)
              FROM attention_turns t JOIN sessions ON sessions.id=t.session_id
              JOIN events p ON p.session_id=t.session_id AND p.seq=t.prompt_seq
             WHERE t.member_id=?2 AND sessions.space_id=?1 AND {VISIBLE}
               AND NOT EXISTS (SELECT 1 FROM team_tasks d
                   WHERE d.session_id=t.session_id AND d.requester_id=?2)
        ), task(ref, subref, id, revision, at, title, context, source) AS (
            SELECT t.id, NULL, 'task:' || t.id, t.status || '/' || t.updated_at, t.updated_at, t.title,
                   t.assistant_name || ' · ' || r.title,
                   json_object('kind','task','room_id',r.id,'thread_id',t.thread_id,'status',t.status)
              FROM team_tasks t JOIN team_rooms r ON r.id=t.room_id
             WHERE t.requester_id=?2 AND t.archived=0 AND t.status IN ('completed','failed')
               AND r.space_id=?1 AND {VISIBLE_ROOM}
        ), reply(ref, subref, id, revision, at, title, context, source) AS (
            SELECT m.id, NULL, 'reply:' || m.id, '1', m.created_at, substr(m.text,1,180),
                   m.author_name || ' · ' || r.title,
                   json_object('kind','reply','room_id',r.id,'thread_id',topic.id,'message_id',m.id)
              FROM team_messages topic JOIN team_rooms r ON r.id=topic.room_id
              JOIN team_messages m ON m.room_id=r.id AND m.thread_id=topic.id
             WHERE topic.thread_id IS NULL AND topic.speaker='member' AND topic.member_id=?2
               AND m.speaker='member' AND m.member_id<>?2 AND r.space_id=?1 AND {VISIBLE_ROOM}
        )"#
    )
}

// Identifiers interpolated into SQL come exclusively from this closed set.
const SOURCES: &[&str] = &["approval", "issue", "turn", "task", "reply"];
const ACTIONABLE: &[&str] = &["approval", "issue"];
const RECEIPT_JOIN: &str = "LEFT JOIN attention_receipts receipt ON receipt.space_id=?1
    AND receipt.member_id=?2 AND receipt.item_id=i.id AND receipt.revision=i.revision";

fn page_sql(filter: AttentionFilter, has_cursor: bool) -> String {
    let (sources, predicate): (&[&str], _) = match filter {
        AttentionFilter::All => (SOURCES, "receipt.state IS NOT 'dismissed'"),
        AttentionFilter::Actionable => (ACTIONABLE, "1"),
        AttentionFilter::Activity => (&["turn", "task"], "receipt.state IS NOT 'dismissed'"),
        AttentionFilter::Reply => (&["reply"], "receipt.state IS NOT 'dismissed'"),
        AttentionFilter::Unread => (SOURCES, "receipt.state IS NULL"),
        AttentionFilter::Dismissed => (&["turn", "task", "reply"], "receipt.state='dismissed'"),
    };
    let cursor = if has_cursor {
        "AND (i.at,i.id)<(?5,?6)"
    } else {
        ""
    };
    // Apply receipts, cursor and LIMIT inside each source. At most five pages of
    // candidates reach the final sort, however long the underlying history.
    let branches = sources
        .iter()
        .map(|s| {
            format!(
                "SELECT * FROM (
        SELECT i.id,i.revision,i.at,i.title,i.context,receipt.state,i.source FROM {s} i
        {RECEIPT_JOIN} WHERE {predicate} {cursor} ORDER BY i.at DESC,i.id DESC LIMIT ?7
    )"
            )
        })
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    format!(
        "{} {branches} ORDER BY at DESC,id DESC LIMIT ?7",
        inbox_sql()
    )
}

fn count_sql(sources: &[&str], unread: bool) -> String {
    let condition = if unread {
        "WHERE receipt.state IS NULL"
    } else {
        ""
    };
    let join = if unread { RECEIPT_JOIN } else { "" };
    let scans = sources
        .iter()
        .map(|s| format!("SELECT 1 FROM {s} i {join} {condition}"))
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    format!("SELECT count(*) FROM ({scans} LIMIT 100)")
}

fn member_role(conn: &Connection, p: &Principal) -> CoreResult<Role> {
    authorize(conn, p, Action::ViewSessions)?;
    Ok(get_member_in(conn, &p.member_id)?.role)
}

fn row_item(row: &Row<'_>) -> rusqlite::Result<AttentionItem> {
    let state: Option<String> = row.get(5)?;
    Ok(AttentionItem {
        id: row.get(0)?,
        revision: row.get(1)?,
        at: row.get(2)?,
        title: row.get(3)?,
        context: row.get(4)?,
        read: state.is_some(),
        dismissed: state.as_deref() == Some("dismissed"),
        source: from_json(6, &row.get::<_, String>(6)?)?,
    })
}

impl Db {
    pub async fn attention_page(
        &self,
        p: &Principal,
        filter: AttentionFilter,
        before: Option<AttentionCursor>,
        limit: u32,
    ) -> CoreResult<AttentionPage> {
        if !(1..=50).contains(&limit)
            || before
                .as_ref()
                .is_some_and(|b| b.id.is_empty() || b.id.len() > 256)
        {
            return Err(CoreError::InvalidInput("待处理分页参数无效".into()));
        }
        let p = p.clone();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let role = member_role(&tx, &p)?;
            let sql = page_sql(filter, before.is_some());
            let mut items = tx
                .prepare_cached(&sql)
                .map_err(storage)?
                .query_map(
                    params![
                        p.space_id.as_str(),
                        p.member_id.as_str(),
                        role.can(Action::ResolveApproval),
                        role.can(Action::PromptSession),
                        before.as_ref().map(|c| c.at),
                        before.as_ref().map(|c| c.id.as_str()),
                        limit + 1
                    ],
                    row_item,
                )
                .map_err(storage)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(storage)?;
            let next_before = if items.len() > limit as usize {
                items.pop();
                items.last().map(|i| AttentionCursor {
                    at: i.at,
                    id: i.id.clone(),
                })
            } else {
                None
            };
            tx.commit().map_err(storage)?;
            Ok(AttentionPage { items, next_before })
        })
        .await
    }

    pub async fn attention_counts(&self, p: &Principal) -> CoreResult<AttentionCounts> {
        let p = p.clone();
        self.read(move |conn| {
            let tx = conn.unchecked_transaction().map_err(storage)?;
            let role = member_role(&tx, &p)?;
            let sql = format!(
                "{} SELECT ({}),({})",
                inbox_sql(),
                count_sql(ACTIONABLE, false),
                count_sql(SOURCES, true)
            );
            let counts = tx
                .prepare_cached(&sql)
                .map_err(storage)?
                .query_row(
                    params![
                        p.space_id.as_str(),
                        p.member_id.as_str(),
                        role.can(Action::ResolveApproval),
                        role.can(Action::PromptSession)
                    ],
                    |r| {
                        Ok(AttentionCounts {
                            actionable: r.get(0)?,
                            unread: r.get(1)?,
                        })
                    },
                )
                .map_err(storage)?;
            tx.commit().map_err(storage)?;
            Ok(counts)
        })
        .await
    }

    pub async fn set_attention_receipt(
        &self,
        p: &Principal,
        req: SetAttentionReceipt,
    ) -> CoreResult<bool> {
        if req.id.is_empty() || req.id.len() > 256 || req.revision.len() > 100 {
            return Err(CoreError::InvalidInput("待处理记录无效".into()));
        }
        let p = p.clone();
        self.write(move |conn| {
            let tx = conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(storage)?;
            let role = member_role(&tx, &p)?;
            let missing = || CoreError::NotFound("待处理记录".into());
            let (kind, key) = req.id.split_once(':').ok_or_else(missing)?;
            let kind = SOURCES
                .iter()
                .copied()
                .find(|s| *s == kind)
                .ok_or_else(missing)?;
            let (key, subkey) = if kind == "turn" {
                let (sid, tid) = key.split_once('/').ok_or_else(missing)?;
                (sid, Some(tid))
            } else {
                (key, None)
            };
            let submatch = if subkey.is_some() {
                "i.subref=?7"
            } else {
                "?7 IS NULL"
            };
            let sql = format!(
                "{} SELECT i.revision FROM {kind} i WHERE i.ref=?6
                AND {submatch} AND i.id=?5",
                inbox_sql()
            );
            let revision: String = tx
                .prepare_cached(&sql)
                .map_err(storage)?
                .query_row(
                    params![
                        p.space_id.as_str(),
                        p.member_id.as_str(),
                        role.can(Action::ResolveApproval),
                        role.can(Action::PromptSession),
                        req.id,
                        key,
                        subkey
                    ],
                    |r| r.get(0),
                )
                .optional()
                .map_err(storage)?
                .ok_or_else(missing)?;
            if revision != req.revision {
                return Err(CoreError::InvalidInput(
                    "这条记录已更新，请刷新后再试".into(),
                ));
            }
            let state = match req.state {
                AttentionReceiptState::Read | AttentionReceiptState::Restore => "read",
                AttentionReceiptState::Dismissed if kind == "approval" || kind == "issue" => {
                    return Err(CoreError::InvalidInput("请在来源中处理这项待办".into()));
                }
                AttentionReceiptState::Dismissed => "dismissed",
            };
            // An old tab marking something read must not reverse another device's
            // dismissal. Only an explicit restore can reopen that same revision.
            let changed = if req.state == AttentionReceiptState::Restore {
                tx.execute(
                    "UPDATE attention_receipts SET state='read' WHERE space_id=?1
                    AND member_id=?2 AND item_id=?3 AND revision=?4 AND state='dismissed'",
                    params![p.space_id.as_str(), p.member_id.as_str(), req.id, revision],
                )
            } else {
                tx.execute(
                    "INSERT INTO attention_receipts(space_id,member_id,item_id,revision,state)
                VALUES(?1,?2,?3,?4,?5) ON CONFLICT(space_id,member_id,item_id) DO UPDATE
                SET revision=excluded.revision,state=excluded.state
                WHERE revision<>excluded.revision OR (state='read' AND excluded.state='dismissed')",
                    params![
                        p.space_id.as_str(),
                        p.member_id.as_str(),
                        req.id,
                        revision,
                        state
                    ],
                )
            }
            .map_err(storage)?
                > 0;
            if changed {
                bump(&tx, &p.space_id, p.member_id.as_str())?;
            }
            tx.commit().map_err(storage)?;
            Ok(changed)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::migrations::MIGRATIONS;

    #[tokio::test]
    async fn upgrades_old_transcripts_without_notifying_unattributed_turns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sqlite");
        let old_version = MIGRATIONS
            .iter()
            .position(|sql| *sql == include_str!("migrations/attention.sql"))
            .unwrap();
        {
            let conn = Connection::open(&path).unwrap();
            for migration in &MIGRATIONS[..old_version] {
                conn.execute_batch(migration).unwrap();
            }
            conn.pragma_update(None, "user_version", i64::try_from(old_version).unwrap())
                .unwrap();
            conn.execute_batch(r#"
                INSERT INTO spaces VALUES ('s','team',1);
                INSERT INTO members(id,space_id,display_name,role,created_at) VALUES ('m','s','M','member',1);
                INSERT INTO sessions(id,space_id,config,status,created_at,updated_at) VALUES ('chat','s','{}','idle',1,1);
                INSERT INTO events VALUES
                    ('chat',1,1,'prompt_submitted','{"turn_id":"first","member_id":"m"}'),
                    ('chat',2,2,'turn_ended','{"turn_id":"first","stop_reason":"end_turn"}'),
                    ('chat',3,3,'prompt_submitted','{"turn_id":"second"}'),
                    ('chat',4,4,'turn_ended','{"turn_id":"second","stop_reason":"failed"}');
            "#).unwrap();
        }
        let db = Db::open(path).unwrap();
        let count = db
            .read(|conn| {
                Ok(conn
                    .query_row("SELECT count(*) FROM attention_turns", [], |r| {
                        r.get::<_, u32>(0)
                    })
                    .unwrap())
            })
            .await
            .unwrap();
        assert_eq!(count, 1);
    }
}
