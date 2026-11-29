use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::{Request, StatusCode, header};
use om_core::auth::{IssuedToken, MAX_MEMBERS_PER_SPACE, Principal, Role};
use om_core::ids::SpaceId;
use om_server::api::{ApiConfig, AppState, build_router};
use om_server::auth::{Auth, generate_secret, hash_secret};
use om_server::db::Db;
use om_server::harness::HarnessRegistry;
use om_server::orchestrator::{Orchestrator, OrchestratorConfig};
use serde_json::{Value, json};
use std::time::Duration;
use tower::ServiceExt;

const INVITES: &str = "/api/v1/team/invites";
const JOIN: &str = "/api/v1/team/join";
const CLAIM: &str = "/api/v1/team/join/claim";

struct Team {
    app: Router,
    db: Db,
    auth: Auth,
    space: SpaceId,
    owner: Principal,
    owner_key: String,
    _dir: tempfile::TempDir,
}

impl Team {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path().join("team.db")).unwrap();
        let space = db.ensure_space("team").await.unwrap();
        let auth = Auth::new(db.clone());
        let (_, owner_token) = auth
            .bootstrap_owner(&space, "Owner", "owner")
            .await
            .unwrap()
            .unwrap();
        let owner = auth.authenticate(&owner_token.secret).await.unwrap();
        let app = build_router(AppState {
            orchestrator: Orchestrator::new(
                db.clone(),
                HarnessRegistry::new(),
                OrchestratorConfig::default(),
            ),
            config: ApiConfig {
                auth_token: String::new(),
                default_space_id: space.clone(),
                static_dir: None,
                allow_cors_origin: None,
            },
        });
        Self {
            app,
            db,
            auth,
            space,
            owner,
            owner_key: owner_token.secret,
            _dir: dir,
        }
    }

    async fn http(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        data: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        let body = match data {
            Some(data) => {
                req = req.header(header::CONTENT_TYPE, "application/json");
                Body::from(data.to_string())
            }
            None => Body::empty(),
        };
        let res = self
            .app
            .clone()
            .oneshot(req.body(body).unwrap())
            .await
            .unwrap();
        let status = res.status();
        assert_eq!(
            res.headers().get(header::CACHE_CONTROL).unwrap(),
            "no-store"
        );
        let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        let data = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, data)
    }

    async fn create(&self, token: &str, role: &str, moderation: bool) -> Value {
        let (status, data) = self
            .http(
                "POST",
                INVITES,
                Some(token),
                Some(json!({"role":role, "requires_approval":moderation})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        data
    }

    async fn join(&self, invite: &Value, name: &str, secret: &str) -> (StatusCode, Value) {
        self.http(
            "POST",
            JOIN,
            None,
            Some(json!({"code":invite["code"], "display_name":name, "claim_secret":secret})),
        )
        .await
    }

    async fn claim(&self, secret: &str, device: Option<&str>) -> (StatusCode, Value) {
        self.http(
            "POST",
            CLAIM,
            None,
            Some(json!({"claim_secret":secret, "device_secret":device})),
        )
        .await
    }

    async fn decide(&self, moderator: &str, id: &str, approve: bool) -> (StatusCode, Value) {
        self.http(
            "POST",
            &format!("/api/v1/team/join-requests/{id}/decide"),
            Some(moderator),
            Some(json!({"approve":approve})),
        )
        .await
    }

    async fn token_for(&self, role: Role, ttl: Option<Duration>) -> IssuedToken {
        let member = self
            .auth
            .add_member(&self.owner, "Colleague", role)
            .await
            .unwrap();
        self.auth
            .issue_token(&self.owner, &member.id, "browser", ttl)
            .await
            .unwrap()
    }
}

fn claim_secret() -> String {
    let secret = generate_secret().unwrap();
    format!("omj_{}", &secret[4..])
}

#[tokio::test]
async fn approved_claim_is_atomic_private_and_safe_to_retry() {
    let t = Team::new().await;
    assert_eq!(
        t.http("GET", INVITES, None, None).await.0,
        StatusCode::UNAUTHORIZED
    );
    let invite = t.create(&t.owner_key, "member", true).await;
    let code = invite["code"].as_str().unwrap();
    assert!(code.starts_with("omi_"));
    assert_eq!(invite["invite"]["max_uses"], 1);
    let a = claim_secret();
    let b = claim_secret();
    let (status, submission) = t.join(&invite, "Wen", &a).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(submission["status"], "pending");
    assert_eq!(t.join(&invite, "Wen", &a).await.1, submission);
    assert_eq!(
        t.join(&invite, "Changed", &a).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, duplicate_name) = t.join(&invite, "Wen", &b).await;
    assert_ne!(duplicate_name["id"], submission["id"]);
    assert_eq!(t.claim(&a, None).await.1, json!({"status":"pending"}));
    assert_eq!(t.db.list_members(&t.space).await.unwrap().len(), 1);
    let (_, list) = t.http("GET", INVITES, Some(&t.owner_key), None).await;
    assert_eq!(list["requests"].as_array().unwrap().len(), 2);
    assert_eq!(list["invites"][0]["uses"], 0);
    for secret in [code, &a, &b] {
        assert!(!list.to_string().contains(secret));
    }

    let id = submission["id"].as_str().unwrap();
    let other = duplicate_name["id"].as_str().unwrap();
    assert_eq!(
        t.decide(&t.owner_key, other, false).await.1["status"],
        "denied"
    );
    assert_eq!(t.claim(&b, None).await.1, json!({"status":"denied"}));
    assert_eq!(
        t.decide(&t.owner_key, other, true).await.0,
        StatusCode::CONFLICT
    );
    let approved = t.decide(&t.owner_key, id, true).await.1;
    assert_eq!(approved["status"], "approved");
    assert_eq!(t.decide(&t.owner_key, id, true).await.1, approved);
    assert_eq!(t.db.list_members(&t.space).await.unwrap().len(), 1);

    // A browser retains its own generated device secret across an interrupted first delivery.
    let device = generate_secret().unwrap();
    let (left, right) = tokio::join!(t.claim(&a, Some(&device)), t.claim(&a, Some(&device)));
    assert_eq!((left.0, right.0), (StatusCode::OK, StatusCode::OK));
    let (joined, second) = if left.1["status"] == "joined" {
        (left.1, right.1)
    } else {
        (right.1, left.1)
    };
    assert_eq!(joined["status"], "joined");
    assert_eq!(joined["issued"]["secret"], device.as_str());
    assert_eq!(second, json!({"status":"claimed"}));
    assert_eq!(t.claim(&a, None).await.1, second);
    assert_eq!(t.join(&invite, "Wen", &a).await.1["status"], "claimed");
    assert_eq!(
        t.join(&invite, "New", &claim_secret()).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, me) = t.http("GET", "/api/v1/me", Some(&device), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (me["display_name"].as_str(), me["role"].as_str()),
        (Some("Wen"), Some("member"))
    );
    assert_eq!(
        t.http("GET", INVITES, Some(&device), None).await.0,
        StatusCode::FORBIDDEN
    );

    let (_, list) = t.http("GET", INVITES, Some(&t.owner_key), None).await;
    assert_eq!(list["invites"][0]["uses"], 1);
    assert_eq!(list["requests"], json!([]));
    let id = id.to_owned();
    let (invite_hash, claim_hash, token_hash): (String, String, String) =
        t.db.read(move |c| {
            c.query_row(
                "SELECT i.code_hash, j.claim_hash, t.token_hash FROM team_invites i
             JOIN team_join_requests j ON j.invite_id = i.id
             JOIN members m ON m.space_id = i.space_id AND m.display_name = 'Wen'
             JOIN device_tokens t ON t.member_id = m.id WHERE j.id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| om_core::CoreError::Storage(e.to_string()))
        })
        .await
        .unwrap();
    assert_eq!(
        (invite_hash, claim_hash, token_hash),
        (hash_secret(code), hash_secret(&a), hash_secret(&device))
    );
    let entries = t.auth.audit_log(&t.owner, None, 100).await.unwrap();
    assert!(entries.iter().any(|e| e.action == "member.joined"));
    let log = format!("{entries:?}");
    for secret in [code, &a, &b, &device] {
        assert!(!log.contains(secret));
    }
}

#[tokio::test]
async fn management_is_space_scoped_and_unclaimed_grants_follow_live_permissions() {
    let t = Team::new().await;
    let admin = t.token_for(Role::Admin, None).await;
    let viewer = t.token_for(Role::Viewer, None).await;
    for role in ["admin", "owner"] {
        let create = json!({"role":role, "requires_approval":false});
        assert_eq!(
            t.http("POST", INVITES, Some(&admin.secret), Some(create))
                .await
                .0,
            StatusCode::FORBIDDEN
        );
    }
    let invite = t.create(&t.owner_key, "admin", true).await;
    let secret = claim_secret();
    let (_, receipt) = t.join(&invite, "Applicant", &secret).await;
    let id = receipt["id"].as_str().unwrap();
    assert_eq!(
        t.decide(&admin.secret, id, true).await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        t.decide(&viewer.secret, id, false).await.0,
        StatusCode::FORBIDDEN
    );
    let revoke = format!("{INVITES}/{}", invite["invite"]["id"].as_str().unwrap());
    assert_eq!(
        t.http("DELETE", &revoke, Some(&admin.secret), None).await.0,
        StatusCode::FORBIDDEN
    );
    let (_, admin_view) = t.http("GET", INVITES, Some(&admin.secret), None).await;
    assert_eq!(admin_view, json!({"invites":[],"requests":[]}));

    let other = t.db.ensure_space("other").await.unwrap();
    let (_, other_owner) = t
        .auth
        .bootstrap_owner(&other, "Elsewhere", "browser")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        t.decide(&other_owner.secret, id, true).await.0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.http("DELETE", &revoke, Some(&other_owner.secret), None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        t.http("GET", INVITES, Some(&other_owner.secret), None)
            .await
            .1,
        json!({"invites":[],"requests":[]})
    );
    let (_, decision) = t.decide(&t.owner_key, id, true).await;
    assert_eq!(decision["status"], "approved");
    assert_eq!(
        t.http("DELETE", &revoke, Some(&t.owner_key), None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        t.http("DELETE", &revoke, Some(&t.owner_key), None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(t.claim(&secret, None).await.0, StatusCode::NOT_FOUND);

    // An approver's withdrawn token and a sponsor's demotion both invalidate unclaimed grants.
    let moderated = t.create(&t.owner_key, "viewer", true).await;
    let held = claim_secret();
    let (_, request) = t.join(&moderated, "Guest", &held).await;
    t.decide(&admin.secret, request["id"].as_str().unwrap(), true)
        .await;
    t.auth
        .revoke_token(&t.owner, &admin.token.id)
        .await
        .unwrap();
    assert_eq!(t.claim(&held, None).await.0, StatusCode::NOT_FOUND);
    let replacement = t
        .auth
        .issue_token(&t.owner, &admin.token.member_id, "replacement", None)
        .await
        .unwrap();
    let direct = t.create(&replacement.secret, "member", false).await;
    let direct_secret = claim_secret();
    assert_eq!(
        t.join(&direct, "Bob", &direct_secret).await.1["status"],
        "approved"
    );
    t.auth
        .change_role(&t.owner, &admin.token.member_id, Role::Viewer)
        .await
        .unwrap();
    assert_eq!(t.claim(&direct_secret, None).await.0, StatusCode::NOT_FOUND);
    assert_eq!(t.db.list_members(&t.space).await.unwrap().len(), 3);
}

#[tokio::test]
async fn space_cap_expiry_and_temporary_credentials_apply_at_claim() {
    let t = Team::new().await;
    let admin = t
        .token_for(Role::Admin, Some(Duration::from_secs(600)))
        .await;
    let invitation = t.create(&admin.secret, "member", false).await;
    assert_eq!(
        invitation["invite"]["expires_at"],
        admin.token.expires_at.unwrap()
    );
    let secret = claim_secret();
    assert_eq!(
        t.join(&invitation, "Teammate", &secret).await.1["status"],
        "approved"
    );
    // Fill every remaining seat between submission and claim. Failed claims must roll back.
    let mut last = None;
    for n in 2..MAX_MEMBERS_PER_SPACE {
        let m = t
            .auth
            .add_member(&t.owner, &format!("Member {n}"), Role::Viewer)
            .await
            .unwrap();
        last = Some(m.id);
    }
    assert_eq!(
        t.claim(&secret, None).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        t.http("GET", INVITES, Some(&t.owner_key), None).await.1["invites"][0]["uses"],
        0
    );
    t.auth
        .disable_member(&t.owner, &last.unwrap())
        .await
        .unwrap();
    let (status, claimed) = t.claim(&secret, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        claimed["issued"]["token"]["expires_at"],
        admin.token.expires_at.unwrap()
    );
    let member = t
        .auth
        .authenticate(claimed["issued"]["secret"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(member.role, Role::Member);
    let next = t.create(&t.owner_key, "viewer", false).await;
    let id = next["invite"]["id"].as_str().unwrap().to_owned();
    let next_secret = claim_secret();
    t.join(&next, "Late", &next_secret).await;
    t.db.write(move |c| {
        c.execute("UPDATE team_invites SET expires_at=0 WHERE id=?1", [id])
            .map_err(|e| om_core::CoreError::Storage(e.to_string()))?;
        Ok(())
    })
    .await
    .unwrap();
    let expired = t.claim(&next_secret, None).await;
    assert_eq!(expired, t.claim(&claim_secret(), None).await);
    assert_eq!(expired.0, StatusCode::NOT_FOUND);
    assert_eq!(
        t.join(&next, "Late", &claim_secret()).await.0,
        StatusCode::NOT_FOUND
    );
}
