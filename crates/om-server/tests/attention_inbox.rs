use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode};
use om_core::attention::AttentionFilter;
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::{Auth, generate_secret, hash_secret};
use om_server::db::Db;
use om_server::harness::HarnessRegistry;
use om_server::orchestrator::Orchestrator;
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use tower::ServiceExt;

const FIXTURE: &str = r#"
INSERT INTO spaces VALUES ('one','Team',1),('two','Other team',1);
INSERT INTO members(id,space_id,display_name,role,created_at) VALUES
    ('alice','one','Alice','member',1),('bob','one','Bob','owner',1),
    ('reader','one','Reader','viewer',1),('out','two','Out','owner',1);
WITH names(id,space) AS (VALUES('shared','one'),('private','one'),('bound','one'),
    ('granted','one'),('legacy','one'),('outside','two'))
INSERT INTO sessions(id,space_id,config,status,created_at,updated_at)
    SELECT id,space,json_object('title',id,'harness_id','mock','cwd','/tmp'),'idle',1,1 FROM names;
INSERT INTO session_access(session_id,owner_id,private,shared,requester_approvals_only) VALUES
    ('shared','bob',0,1,0),('private','bob',1,0,0),('bound','bob',0,0,1),('granted','bob',0,0,0);
INSERT INTO session_control_requests VALUES ('granted','alice',1),('bound','alice',1),('private','alice',1);
INSERT INTO approvals(id,session_id,harness_request_id,title,options,status,created_at)
    SELECT id,id,id,id,'[]','pending',100 FROM sessions;
INSERT INTO space_issues(space_id,number,title,body,status,created_by,assignee_id,updated_at) VALUES
    ('one',1,'Mine','','open','bob','alice',100),('one',2,'Other','','review','bob','bob',100),
    ('one',3,'Done','','completed','bob','alice',100),('two',1,'Elsewhere','','open','out','out',100);
WITH inputs(sid,seq,turn,actor) AS (VALUES
    ('shared',1,'finished','alice'),('shared',3,'failed','alice'),('shared',5,'stopped','alice'),
    ('shared',7,'someone-else','bob'),('private',1,'hidden','alice'))
INSERT INTO events(session_id,seq,ts,type,payload)
    SELECT sid,seq,99,'prompt_submitted',json_object('type','prompt_submitted','member_id',actor,
        'turn_id',turn,'prompt',json_object('content',json_array(json_object('type','text','text',turn)))) FROM inputs;
INSERT INTO events(session_id,seq,ts,type,payload)
    SELECT session_id,seq+1,100,'turn_ended',json_object('type','turn_ended','turn_id',
        json_extract(payload,'$.turn_id'),'stop_reason',
        CASE json_extract(payload,'$.turn_id') WHEN 'stopped' THEN 'cancelled'
        WHEN 'failed' THEN 'failed' ELSE 'end_turn' END) FROM events WHERE type='prompt_submitted';
INSERT INTO team_rooms(id,space_id,room_key,kind,title,owner_id,peer_id,created_at) VALUES
    ('channel','one','public','channel','Channel',NULL,NULL,1),
    ('locked','one','private','direct','Locked','bob','reader',1);
INSERT INTO team_messages(id,room_id,thread_id,speaker,author_name,member_id,text,created_at) VALUES
    ('topic','channel',NULL,'member','Alice','alice','An idea',100),
    ('answer','channel','topic','member','Bob','bob','Answer',100),
    ('my-reply','channel','topic','member','Alice','alice','My own reply',100),
    ('hidden-topic','locked',NULL,'member','Alice','alice','Old topic',100),
    ('hidden-reply','locked','hidden-topic','member','Bob','bob','Hidden reply',100);
INSERT INTO team_assistants(id,space_id,name,description,instructions,harness_id)
    VALUES ('bot','one','Bot','','','mock');
INSERT INTO team_tasks(id,room_id,thread_id,origin_thread_id,requester_id,assistant_id,assistant_name,
        profile_json,title,status,created_at,updated_at)
    VALUES ('job','channel','topic','topic','alice','bot','Bot','{}','My task','completed',1,100),
        ('hidden-job','locked','hidden-topic','hidden-topic','alice','bot','Bot','{}','Hidden task','failed',1,100);
"#;

struct Team {
    _dir: tempfile::TempDir,
    db: Db,
    app: Router,
    tokens: HashMap<&'static str, String>,
}

impl Team {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("attention.db")).unwrap();
        let tokens: HashMap<_, _> = ["alice", "bob", "reader", "out"]
            .into_iter()
            .map(|id| (id, generate_secret().unwrap()))
            .collect();
        let secrets = tokens.clone();
        db.write(move |conn| {
            conn.execute_batch(FIXTURE).unwrap();
            for (id, secret) in secrets {
                conn.execute(
                    "INSERT INTO device_tokens(id,member_id,token_hash,label,created_at)
                    VALUES(?1,?1,?2,'test',1)",
                    params![id, hash_secret(&secret)],
                )
                .unwrap();
            }
            Ok(())
        })
        .await
        .unwrap();
        let app = build_router(AppState {
            orchestrator: Orchestrator::new(db.clone(), HarnessRegistry::new(), Default::default()),
            config: ApiConfig {
                default_space_id: "one".into(),
                auth_token: String::new(),
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        Self {
            _dir: dir,
            db,
            app,
            tokens,
        }
    }

    async fn call(
        &self,
        who: &str,
        method: &str,
        path: &str,
        body: Value,
        status: StatusCode,
    ) -> Value {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api/v1/team/{path}"))
            .header("authorization", format!("Bearer {}", self.tokens[who]))
            .header("content-type", "application/json")
            .body(if body.is_null() {
                Body::empty()
            } else {
                Body::from(body.to_string())
            })
            .unwrap();
        let res = self.app.clone().oneshot(req).await.unwrap();
        let actual = res.status();
        let bytes = to_bytes(res.into_body(), 1 << 20).await.unwrap();
        assert_eq!(
            actual,
            status,
            "{method} {path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        }
    }

    async fn get(&self, who: &str, query: &str) -> Value {
        self.call(
            who,
            "GET",
            &format!("attention{query}"),
            Value::Null,
            StatusCode::OK,
        )
        .await
    }

    async fn mark(&self, who: &str, id: &str, rev: &str, state: &str, status: StatusCode) {
        self.call(
            who,
            "PUT",
            "attention/receipt",
            json!({"id":id,"revision":rev,"state":state}),
            status,
        )
        .await;
    }
}

fn ids(page: &Value) -> BTreeSet<&str> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn approvals_follow_live_session_control_and_never_cross_space() {
    let t = Team::new().await;
    for who in ["alice", "bob", "reader", "out"] {
        let actor = Auth::new(t.db.clone())
            .authenticate(&t.tokens[who])
            .await
            .unwrap();
        let page = t.get(who, "?filter=actionable").await;
        let visible = ids(&page);
        for sid in ["shared", "private", "bound", "granted", "legacy", "outside"] {
            let access = t.db.session_access(&sid.into(), &actor).await;
            assert_eq!(
                visible.contains(format!("approval:{sid}").as_str()),
                access.is_ok_and(|a| a.can_approve),
                "{who} / {sid}"
            );
        }
    }
    t.mark(
        "alice",
        "approval:bound",
        "1",
        "read",
        StatusCode::NOT_FOUND,
    )
    .await;
    t.mark(
        "alice",
        "approval:outside",
        "1",
        "read",
        StatusCode::NOT_FOUND,
    )
    .await;
    assert_eq!(t.get("alice", "/counts").await["actionable"], 4);
    t.db.write(|c| {
        c.execute(
            "DELETE FROM session_control_requests WHERE session_id='granted' AND member_id='alice'",
            [],
        )
        .unwrap();
        c.execute(
            "UPDATE approvals SET status='resolved' WHERE id='legacy'",
            [],
        )
        .unwrap();
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(t.get("alice", "/counts").await["actionable"], 2);
    t.mark(
        "alice",
        "approval:granted",
        "1",
        "read",
        StatusCode::NOT_FOUND,
    )
    .await;
}

#[tokio::test]
async fn receipts_survive_reopen_and_reading_does_not_complete_work() {
    let t = Team::new().await;
    for _ in 0..2 {
        t.mark(
            "alice",
            "approval:shared",
            "1",
            "read",
            StatusCode::NO_CONTENT,
        )
        .await;
    }
    t.mark(
        "alice",
        "approval:shared",
        "1",
        "dismissed",
        StatusCode::BAD_REQUEST,
    )
    .await;
    assert!(ids(&t.get("bob", "?filter=unread").await).contains("approval:shared"));
    let reopened = Db::open(t.db.path()).unwrap();
    let actor = Auth::new(reopened.clone())
        .authenticate(&t.tokens["alice"])
        .await
        .unwrap();
    let page = reopened
        .attention_page(&actor, AttentionFilter::Actionable, None, 10)
        .await
        .unwrap();
    assert!(
        page.items
            .iter()
            .any(|i| i.id == "approval:shared" && i.read)
    );
    assert_eq!(
        reopened.attention_counts(&actor).await.unwrap().actionable,
        4
    );

    t.mark("alice", "issue:1", "1", "read", StatusCode::NO_CONTENT)
        .await;
    t.call(
        "bob",
        "PATCH",
        "issues/1",
        json!({"expected_version":1,"status":"review"}),
        StatusCode::OK,
    )
    .await;
    assert!(ids(&t.get("alice", "?filter=unread").await).contains("issue:1"));
    t.mark("alice", "issue:1", "1", "read", StatusCode::BAD_REQUEST)
        .await;
    t.call(
        "bob",
        "PATCH",
        "issues/1",
        json!({"expected_version":2,"assignee_id":"bob"}),
        StatusCode::OK,
    )
    .await;
    assert!(!ids(&t.get("alice", "").await).contains("issue:1"));
    t.mark("alice", "issue:1", "3", "read", StatusCode::NOT_FOUND)
        .await;
    assert!(ids(&t.get("bob", "?filter=unread").await).contains("issue:1"));
}

#[tokio::test]
async fn personal_results_and_replies_have_safe_destinations_and_can_be_restored() {
    let t = Team::new().await;
    let activity = t.get("alice", "?filter=activity").await;
    assert_eq!(
        ids(&activity),
        BTreeSet::from([
            "task:job",
            "turn:shared/failed",
            "turn:shared/finished",
            "turn:shared/stopped"
        ])
    );
    let reason = |id: &str| {
        activity["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .unwrap()["source"]["reason"]
            .as_str()
            .unwrap()
    };
    assert_eq!(reason("turn:shared/finished"), "end_turn");
    assert_eq!(reason("turn:shared/stopped"), "cancelled");
    assert_eq!(reason("turn:shared/failed"), "failed");
    let reply = t.get("alice", "?filter=reply").await;
    assert_eq!(ids(&reply), BTreeSet::from(["reply:answer"]));
    assert_eq!(
        reply["items"][0]["source"],
        json!({"kind":"reply","room_id":"channel","thread_id":"topic","message_id":"answer"})
    );
    t.mark("bob", "reply:answer", "1", "read", StatusCode::NOT_FOUND)
        .await;
    t.mark(
        "alice",
        "reply:hidden-reply",
        "1",
        "read",
        StatusCode::NOT_FOUND,
    )
    .await;
    t.mark(
        "alice",
        "task:hidden-job",
        "failed/100",
        "read",
        StatusCode::NOT_FOUND,
    )
    .await;
    t.mark(
        "alice",
        "reply:answer",
        "1",
        "dismissed",
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(ids(&t.get("alice", "?filter=reply").await).is_empty());
    assert!(ids(&t.get("alice", "?filter=dismissed").await).contains("reply:answer"));
    t.mark("alice", "reply:answer", "1", "read", StatusCode::NO_CONTENT)
        .await;
    assert!(ids(&t.get("alice", "?filter=dismissed").await).contains("reply:answer"));
    t.mark(
        "alice",
        "reply:answer",
        "1",
        "restore",
        StatusCode::NO_CONTENT,
    )
    .await;
    assert!(ids(&t.get("alice", "?filter=reply").await).contains("reply:answer"));
    assert!(!ids(&t.get("alice", "?filter=unread").await).contains("reply:answer"));
}

#[tokio::test]
async fn cursor_orders_same_millisecond_items_without_skips_or_duplicates() {
    let t = Team::new().await;
    let expected = t.get("alice", "").await;
    let mut query = "?limit=2".to_owned();
    let mut seen = BTreeSet::new();
    for _ in 0..10 {
        let page = t.get("alice", &query).await;
        for id in ids(&page) {
            assert!(seen.insert(id.to_owned()));
        }
        let Some(next) = page.get("next_before") else {
            break;
        };
        query = format!(
            "?limit=2&before_at={}&before_id={}",
            next["at"],
            next["id"].as_str().unwrap()
        );
    }
    assert_eq!(
        seen.iter().map(String::as_str).collect::<BTreeSet<_>>(),
        ids(&expected)
    );
    t.call(
        "alice",
        "GET",
        "attention?before_at=7",
        Value::Null,
        StatusCode::BAD_REQUEST,
    )
    .await;
}
