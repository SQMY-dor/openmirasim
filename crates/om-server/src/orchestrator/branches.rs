use super::Orchestrator;
use crate::auth::hash_secret;
use crate::db::session_branches::{BranchSeed, SessionOrigin};
use om_core::auth::Principal;
use om_core::content::Prompt;
use om_core::ids::SessionId;
use om_core::session::SessionSummary;
use om_core::session_branches::{BranchMode, CreateSessionBranch};
use om_core::session_sharing::ScopedSessionAccess;
use om_core::{CoreError, CoreResult};

fn validate(req: &CreateSessionBranch) -> CoreResult<()> {
    if req.request_id.is_empty()
        || req.request_id.len() > 128
        || !req
            .request_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(CoreError::InvalidInput("invalid branch request key".into()));
    }
    if req.mode == BranchMode::Rerun
        && (req.title.is_some()
            || req.harness_id.is_some()
            || req.model.is_some()
            || req.instruction.is_some())
    {
        return Err(CoreError::InvalidInput(
            "rerun uses the original prompt, agent and model".into(),
        ));
    }
    for (value, limit) in [
        (&req.title, 160),
        (&req.harness_id, 160),
        (&req.model, 256),
        (&req.instruction, 16_384),
    ] {
        if value
            .as_ref()
            .is_some_and(|s| s.trim().is_empty() || s.chars().count() > limit)
        {
            return Err(CoreError::InvalidInput(format!(
                "branch input must have 1–{limit} characters"
            )));
        }
    }
    Ok(())
}

impl Orchestrator {
    pub(crate) async fn create_branch(
        &self,
        source: SessionId,
        actor: Principal,
        req: CreateSessionBranch,
    ) -> CoreResult<SessionSummary> {
        let db = self.db();
        let parent = db.visible_session(&source, &actor).await?;
        db.require_session_control(&source, &actor.member_id)
            .await?;
        validate(&req)?;
        let request_hash = hash_secret(
            &serde_json::to_string(&req).map_err(|e| CoreError::Storage(e.to_string()))?,
        );
        let existing = || {
            db.repeated_branch(
                source.clone(),
                actor.member_id.clone(),
                req.request_id.clone(),
                request_hash.clone(),
            )
        };
        if let Some(child) = existing().await? {
            return Ok(child);
        }
        let snapshot = db
            .turn_snapshot(source.clone(), req.turn_id.clone(), req.mode)
            .await?;
        let mut config = parent.config;
        let base_commit = if let Some(workspace) = &config.workspace_id {
            let base = db
                .get_worktree(&source)
                .await?
                .filter(|w| w.info.workspace_id.as_ref() == Some(workspace))
                .and_then(|w| w.info.base_commit)
                .filter(|id| {
                    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .ok_or_else(|| {
                    CoreError::InvalidInput(
                        "the source checkout has no recorded Git base commit".into(),
                    )
                })?;
            Some(base)
        } else {
            None
        };
        let label = match req.mode {
            BranchMode::Fork => "分叉",
            BranchMode::Rerun => "重跑",
        };
        let parent_title = config.title.as_deref().unwrap_or(&config.harness_id);
        config.title = Some(
            req.title
                .as_ref()
                .map(|s| s.trim().to_owned())
                .unwrap_or_else(|| {
                    format!(
                        "{} · 第 {} 轮{label}",
                        parent_title.chars().take(100).collect::<String>(),
                        snapshot.number
                    )
                }),
        );
        if let Some(harness_id) = &req.harness_id {
            if harness_id.trim() != config.harness_id {
                config.model = None;
            }
            config.harness_id = harness_id.trim().to_owned();
        }
        if let Some(model) = &req.model {
            if !self
                .harness_for(&config.harness_id, &actor.space_id)?
                .supports_model_override()
            {
                return Err(CoreError::InvalidInput(
                    "这个 Agent 使用自己的模型配置，无法在分叉时指定模型。".into(),
                ));
            }
            if !crate::harness::probe::is_safe_cli_arg_value(model.trim()) {
                return Err(CoreError::InvalidInput("模型标识包含不支持的字符。".into()));
            }
            config.model = Some(model.trim().to_owned());
        }
        config.cwd.clear(); // Every branch is assigned a freshly prepared checkout or scratch directory.
        let access = db.session_access(&source, &actor).await?;
        let settings = ScopedSessionAccess {
            private: true,
            shared: false,
            requester_approvals_only: access.requester_approvals_only,
        };
        let seed = BranchSeed {
            source: source.clone(),
            actor: actor.clone(),
            turn: req.turn_id,
            number: snapshot.number,
            mode: req.mode,
            request_id: req.request_id.clone(),
            request_hash: request_hash.clone(),
            base_commit,
            history: snapshot.history,
            truncated: snapshot.truncated,
            first_prompt: match req.mode {
                BranchMode::Fork => req.instruction.map(Prompt::text),
                BranchMode::Rerun => Some(snapshot.original),
            },
        };
        let created = self
            .create_session_with_access(
                actor.space_id.clone(),
                config,
                Some(actor.member_id.clone()),
                Some(settings),
                Some(SessionOrigin::Branch(Box::new(seed))),
            )
            .await;
        match created {
            Ok(child) => Ok(child),
            // A concurrent retry may have won the unique request key. The losing
            // transaction rolls back and its unbound checkout is discarded.
            Err(error) => existing().await?.ok_or(error),
        }
    }
}
