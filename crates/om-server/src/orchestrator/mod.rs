//! Session orchestration (W0-4).
//!
//! The [`Orchestrator`] owns one actor per live session (see `actor.rs`), the per-session
//! broadcast hub, and the harness registry. It is the API the REST / WebSocket layer
//! (W0-5) calls; it never exposes harness internals.
//!
//! Invariants:
//! - Every event of a live session is appended by its actor: persisted first, then
//!   broadcast. Subscribers therefore see a gapless stream (see [`Subscription`]).
//! - Approvals are resolved through the actor with a first-writer-wins update, so two
//!   members answering at once get exactly one success.
//! - One turn at a time per session. `submit_prompt` refuses a prompt while a turn runs;
//!   `send_prompt` (W2-3) queues it, puts it next, or steers the running turn.

mod actor;
mod branches;
mod hub;

/// How many times `close_session` waits for an exiting actor to release its slot.
const CLOSE_RETRIES: u32 = 200;

pub use hub::Subscription;

use crate::approval::ApprovalPolicy;
use crate::db::Db;
use crate::db::session_branches::{SessionOrigin, SessionSetup};
pub use crate::harness::HarnessRegistry;
use crate::proxy::{KeyProxy, ProxyEnvSandbox, SessionGrant};
use crate::sandbox::ScopedSandbox;
use crate::workspace::WorkspaceManager;
use actor::{ActorSpec, Command};
use hub::EventHub;
use om_core::approval::{ApprovalDecision, ApprovalRecord};
use om_core::content::Prompt;
use om_core::event::EventPayload;
use om_core::harness::Harness;
use om_core::ids::{ApprovalId, MemberId, QueuedPromptId, SessionId, SpaceId, TurnId};
use om_core::queue::{QueuedPrompt, SubmitMode, SubmitOutcome};
use om_core::sandbox::{DirectSandbox, Sandbox, SandboxMode};
use om_core::session::{SessionConfig, SessionStatus, SessionSummary};
use om_core::session_sharing::ScopedSessionAccess;
use om_core::{CoreError, CoreResult};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::{mpsc, oneshot};

/// Orchestrator settings.
#[derive(Debug, Clone)]
pub struct OrchestratorConfig {
    /// Permit `SandboxMode::Direct` (no isolation). Only for single-developer setups
    /// bound to loopback; the server binary must refuse it otherwise.
    pub allow_direct_sandbox: bool,
    /// Per-session broadcast buffer; slower subscribers replay from SQLite.
    pub broadcast_capacity: usize,
    /// Per-session command queue depth.
    pub command_capacity: usize,
}

impl Default for OrchestratorConfig {
    fn default() -> Self {
        Self {
            allow_direct_sandbox: false,
            broadcast_capacity: 1024,
            command_capacity: 64,
        }
    }
}

/// A session's slot in the live map. `tx` is `None` while the slot is reserved (an
/// agent is being started, or a stopped session is being closed), so two starts, or a
/// start and a close, can never interleave (review P1-8). `generation` tells a stale
/// actor's exit apart from the slot of a newer one.
struct LiveEntry {
    generation: u64,
    tx: Option<mpsc::Sender<Command>>,
}

type Live = Arc<Mutex<HashMap<SessionId, LiveEntry>>>;

static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A reserved live slot; released on drop unless an actor took it over.
struct Reservation {
    live: Live,
    id: SessionId,
    generation: u64,
    armed: bool,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut map) = self.live.lock()
            && map
                .get(&self.id)
                .is_some_and(|e| e.generation == self.generation)
        {
            map.remove(&self.id);
        }
    }
}

/// Entry point for session lifecycle, prompts, approvals and subscriptions.
#[derive(Clone)]
pub struct Orchestrator {
    db: Db,
    hub: Arc<EventHub>,
    registry: HarnessRegistry,
    config: OrchestratorConfig,
    live: Live,
    bwrap: Option<Arc<dyn Sandbox>>,
    workspaces: Option<WorkspaceManager>,
    approval_policy: ApprovalPolicy,
    key_proxy: Option<KeyProxy>,
}

impl Orchestrator {
    pub fn new(db: Db, registry: HarnessRegistry, config: OrchestratorConfig) -> Self {
        Self {
            db,
            hub: Arc::new(EventHub::new(config.broadcast_capacity)),
            registry,
            config,
            live: Live::default(),
            bwrap: None,
            workspaces: None,
            approval_policy: ApprovalPolicy::default(),
            key_proxy: None,
        }
    }

    /// Routes model API calls of `Bwrap` sessions through the host key proxy: each
    /// session's agent gets a session token and loopback base URLs instead of real keys,
    /// and the token is revoked when the session's agent stops.
    pub fn with_key_proxy(mut self, proxy: KeyProxy) -> Self {
        self.key_proxy = Some(proxy);
        self
    }

    pub fn key_proxy(&self) -> Option<&KeyProxy> {
        self.key_proxy.as_ref()
    }

    /// Enables workspaces: sessions with a `workspace_id` run in their own Git worktree,
    /// and sandboxed sessions without one get a private scratch dir.
    pub fn with_workspaces(mut self, manager: WorkspaceManager) -> Self {
        self.workspaces = Some(manager);
        self
    }

    /// Replaces the approval policy (default: [`ApprovalPolicy::default`]). Applies to
    /// sessions started or resumed afterwards.
    pub fn with_approval_policy(mut self, policy: ApprovalPolicy) -> Self {
        self.approval_policy = policy;
        self
    }

    pub fn approval_policy(&self) -> &ApprovalPolicy {
        &self.approval_policy
    }

    pub fn workspaces(&self) -> Option<&WorkspaceManager> {
        self.workspaces.as_ref()
    }

    fn workspace_manager(&self) -> CoreResult<&WorkspaceManager> {
        self.workspaces
            .as_ref()
            .ok_or_else(|| CoreError::Unsupported {
                harness: "server".into(),
                capability: "workspaces (not configured on this server)",
            })
    }

    /// The session's sandbox: scoped to its worktree / git dir / HOME when it has one,
    /// and given key-proxy credentials instead of real keys when the proxy is enabled
    /// (the grant is returned so exactly this token is revoked when the agent stops).
    async fn session_sandbox(
        &self,
        id: &SessionId,
        space: &SpaceId,
        config: &SessionConfig,
    ) -> CoreResult<(Arc<dyn Sandbox>, Option<SessionGrant>)> {
        let sandbox = self.scoped_sandbox(id, config).await?;
        match &self.key_proxy {
            Some(proxy) => {
                // Bound to the space so its subscription pools apply immediately and across turns.
                let grant = proxy.grant_in_space(id, space)?;
                Ok((
                    Arc::new(ProxyEnvSandbox::live(
                        sandbox,
                        proxy.clone(),
                        Some(space.clone()),
                        &grant,
                    )),
                    Some(grant),
                ))
            }
            None => Ok((sandbox, None)),
        }
    }

    /// Whether `SandboxMode::Direct` is permitted by server configuration.
    pub fn allow_direct_sandbox(&self) -> bool {
        self.config.allow_direct_sandbox
    }

    /// Returns whether a session currently has a live or starting actor.
    pub fn is_session_live(&self, id: &SessionId) -> bool {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(id)
    }

    /// Builds the scoped sandbox (bwrap + worktree + gitdir overlays + per-session HOME,
    /// or `DirectSandbox` when explicitly allowed) for an interactive PTY shell.
    pub async fn pty_sandbox(
        &self,
        id: &SessionId,
        config: &SessionConfig,
    ) -> CoreResult<Arc<dyn Sandbox>> {
        self.scoped_sandbox(id, config).await
    }

    /// Reserves the session's live slot, failing when an agent runs or is starting.
    fn reserve(&self, id: &SessionId) -> CoreResult<Reservation> {
        let mut map = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if map.contains_key(id) {
            return Err(CoreError::InvalidInput(format!(
                "session {id} is already running or starting"
            )));
        }
        let generation = NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        map.insert(
            id.clone(),
            LiveEntry {
                generation,
                tx: None,
            },
        );
        Ok(Reservation {
            live: self.live.clone(),
            id: id.clone(),
            generation,
            armed: true,
        })
    }

    async fn scoped_sandbox(
        &self,
        id: &SessionId,
        config: &SessionConfig,
    ) -> CoreResult<Arc<dyn Sandbox>> {
        let base = self.sandbox_for(config.sandbox)?;
        let Some(mgr) = &self.workspaces else {
            return Ok(base);
        };
        let wt = match self.db.get_worktree(id).await? {
            Some(wt) if wt.info.removed_at.is_none() => wt,
            Some(_) => {
                return Err(CoreError::InvalidInput(
                    "the session's worktree has been removed".into(),
                ));
            }
            None if config.workspace_id.is_some() || config.sandbox == SandboxMode::Bwrap => {
                return Err(CoreError::Workspace(
                    "session has no worktree record".into(),
                ));
            }
            None => return Ok(base),
        };
        let paths = mgr.sandbox_paths(&wt).await?;
        Ok(Arc::new(ScopedSandbox::new(
            base,
            paths.writable,
            paths.readonly,
            paths.home,
        )))
    }

    /// Enables `SandboxMode::Bwrap` sessions with the given (probed) sandbox, e.g.
    /// `BwrapSandbox::default().probe().await?`.
    pub fn with_bwrap_sandbox(mut self, sandbox: Arc<dyn Sandbox>) -> Self {
        debug_assert_eq!(sandbox.mode(), SandboxMode::Bwrap);
        self.bwrap = Some(sandbox);
        self
    }

    /// Whether a Bubblewrap sandbox is configured on this orchestrator.
    pub fn has_bwrap_sandbox(&self) -> bool {
        self.bwrap.is_some()
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    /// The harness registry (for listing available harnesses).
    pub fn registry(&self) -> &HarnessRegistry {
        &self.registry
    }

    /// Registered harness ids, sorted.
    pub fn harness_ids(&self) -> Vec<String> {
        self.registry.list().into_iter().map(|d| d.id).collect()
    }

    /// Marks sessions left live by a previous process as `Failed`. Call once at startup,
    /// before accepting requests.
    pub async fn recover(&self) -> CoreResult<Vec<SessionId>> {
        self.db.recover_after_restart().await
    }

    fn sandbox_for(&self, mode: SandboxMode) -> CoreResult<Arc<dyn Sandbox>> {
        match mode {
            SandboxMode::Direct if self.config.allow_direct_sandbox => Ok(Arc::new(DirectSandbox)),
            SandboxMode::Direct => Err(CoreError::InvalidInput(
                "sandbox mode `direct` is disabled on this server".into(),
            )),
            SandboxMode::Bwrap => self.bwrap.clone().ok_or_else(|| CoreError::Unsupported {
                harness: "server".into(),
                capability: "bwrap sandbox (not configured on this server)",
            }),
        }
    }

    fn harness_for(&self, id: &str, space: &SpaceId) -> CoreResult<Arc<dyn Harness>> {
        self.registry.require_for_space(id, space)
    }

    fn spawn_actor(
        &self,
        spec: ActorSpec,
        mut reservation: Reservation,
        grant: Option<SessionGrant>,
    ) {
        let (tx, rx) = mpsc::channel(self.config.command_capacity);
        let id = spec.session_id.clone();
        let generation = reservation.generation;
        let mut map = self
            .live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = map.get_mut(&id)
            && entry.generation == generation
        {
            entry.tx = Some(tx);
        }
        drop(map);
        reservation.armed = false;
        // Weak: once every Orchestrator clone is dropped, the command senders go away and
        // actors shut their agents down instead of being kept alive by this callback.
        let live = Arc::downgrade(&self.live);
        let proxy = self.key_proxy.clone();
        let credit_turn = proxy
            .as_ref()
            .zip(grant.as_ref())
            .and_then(|(proxy, grant)| proxy.credit_turn(grant));
        let on_exit = move || {
            if let (Some(proxy), Some(grant)) = (&proxy, &grant) {
                proxy.revoke_grant(&id, grant);
            }
            if let Some(live) = live.upgrade() {
                let mut map = live
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if map.get(&id).is_some_and(|e| e.generation == generation) {
                    map.remove(&id);
                }
            }
        };
        tokio::spawn(actor::run(
            self.db.clone(),
            self.hub.clone(),
            spec,
            credit_turn,
            rx,
            on_exit,
        ));
    }

    fn live_sender(&self, id: &SessionId) -> Option<mpsc::Sender<Command>> {
        self.live
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .and_then(|e| e.tx.clone())
    }

    async fn send<T>(
        &self,
        id: &SessionId,
        make: impl FnOnce(oneshot::Sender<CoreResult<T>>) -> Command,
    ) -> CoreResult<T> {
        let tx = match self.live_sender(id) {
            Some(tx) => tx,
            None => {
                let s = self.db.get_session(id).await?;
                return Err(CoreError::InvalidTransition {
                    from: s.status,
                    to: SessionStatus::Running,
                });
            }
        };
        let (reply, rx) = oneshot::channel();
        tx.send(make(reply))
            .await
            .map_err(|_| CoreError::InvalidInput("session is no longer running".into()))?;
        rx.await
            .map_err(|_| CoreError::InvalidInput("session is no longer running".into()))?
    }

    /// Creates a session and starts its harness in the background. The returned summary
    /// is in `Starting`; watch the stream for `HarnessReady` / `Idle` or `Failed`.
    pub async fn create_session(
        &self,
        space_id: SpaceId,
        config: SessionConfig,
        created_by: Option<MemberId>,
    ) -> CoreResult<SessionSummary> {
        self.create_session_with_access(space_id, config, created_by, None, None)
            .await
    }

    /// Creates the session, owner policy and first event in one transaction, before
    /// publishing anything or starting a harness.
    pub async fn create_scoped_session(
        &self,
        space_id: SpaceId,
        config: SessionConfig,
        owner: MemberId,
        settings: ScopedSessionAccess,
    ) -> CoreResult<SessionSummary> {
        self.create_session_with_access(space_id, config, Some(owner), Some(settings), None)
            .await
    }

    pub(crate) fn require_shareable_harness(&self, id: &str, space: &SpaceId) -> CoreResult<()> {
        let harness = self.harness_for(id, space)?;
        if harness.capabilities().remote_screen {
            return Err(CoreError::InvalidInput(
                "a shared agent needs a sandboxed headless harness".into(),
            ));
        }
        if !harness.capabilities().native_approval {
            return Err(CoreError::InvalidInput(
                "a shared agent requires a harness with native tool approval".into(),
            ));
        }
        if self.key_proxy.is_none() && harness.has_private_provider_env() {
            return Err(CoreError::InvalidInput(
                "configure the model key proxy before sharing an agent that receives host provider credentials".into(),
            ));
        }
        self.sandbox_for(SandboxMode::Bwrap)?;
        self.workspace_manager()?;
        Ok(())
    }

    pub(crate) async fn create_agent_share_session(
        &self,
        grant: crate::db::agent_shares::AgentShareGrant,
    ) -> CoreResult<SessionSummary> {
        grant.require_capacity()?;
        self.require_shareable_harness(&grant.assistant.harness_id, &grant.space)?;
        // Bubblewrap replaces cwd with the prepared guest checkout or a fresh scratch directory.
        let config = SessionConfig {
            harness_id: grant.assistant.harness_id,
            model: grant.assistant.model,
            workspace_id: grant.assistant.workspace_id,
            cwd: String::new(),
            sandbox: SandboxMode::Bwrap,
            title: Some(grant.share.name),
        };
        self.create_session_with_access(
            grant.space,
            config,
            Some(grant.share.created_by),
            Some(ScopedSessionAccess {
                private: true,
                shared: false,
                requester_approvals_only: true,
            }),
            Some(SessionOrigin::Guest(grant.share.id)),
        )
        .await
    }

    fn policy_for(&self, access: Option<ScopedSessionAccess>) -> ApprovalPolicy {
        if access.is_some_and(|a| a.requester_approvals_only) {
            ApprovalPolicy {
                timeout: self.approval_policy.timeout,
                ..ApprovalPolicy::ask_always()
            }
        } else {
            self.approval_policy.clone()
        }
    }

    async fn create_session_with_access(
        &self,
        space_id: SpaceId,
        mut config: SessionConfig,
        created_by: Option<MemberId>,
        access: Option<ScopedSessionAccess>,
        origin: Option<SessionOrigin>,
    ) -> CoreResult<SessionSummary> {
        let harness = self.harness_for(&config.harness_id, &space_id)?;
        self.sandbox_for(config.sandbox)?;
        // Sandboxed sessions never run in a caller-chosen host directory: they get a
        // worktree of their workspace, or a private scratch dir.
        let branch = matches!(&origin, Some(SessionOrigin::Branch(_)));
        let guest = matches!(&origin, Some(SessionOrigin::Guest(_)));
        let base = match &origin {
            Some(SessionOrigin::Branch(seed)) => seed.base_commit.as_deref(),
            _ => None,
        };
        let needs_tree = branch
            || config.workspace_id.is_some()
            || config.sandbox == SandboxMode::Bwrap
            || (config.cwd.trim().is_empty() && self.workspaces.is_some());
        let prepared = if needs_tree {
            let mgr = self.workspace_manager()?;
            if let Some(ws_id) = &config.workspace_id {
                let ws = mgr.get(ws_id).await?;
                if ws.space_id != space_id {
                    return Err(CoreError::NotFound(format!("workspace {ws_id}")));
                }
            }
            let p = mgr
                .prepare(config.workspace_id.as_ref(), base, created_by.as_ref())
                .await?;
            config.cwd = p.cwd().to_string();
            Some(p)
        } else {
            None
        };
        let created = self
            .db
            .create_session_with_access(
                space_id,
                config.clone(),
                created_by.clone(),
                access,
                Some(SessionSetup {
                    origin,
                    worktree: prepared.as_ref().map(|p| p.stored.clone()),
                }),
            )
            .await;
        let (summary, event) = match created {
            Ok(v) => v,
            Err(e) => {
                if let (Some(p), Some(mgr)) = (prepared, &self.workspaces) {
                    mgr.discard(p).await;
                }
                return Err(e);
            }
        };
        self.hub.publish(std::slice::from_ref(&event));
        let reservation = match self.reserve(&summary.id) {
            Ok(reservation) => reservation,
            Err(e) => {
                if guest {
                    self.db.release_agent_share_slot(&summary.id).await?;
                }
                return Err(e);
            }
        };
        let (sandbox, grant) = match self
            .session_sandbox(&summary.id, &summary.space_id, &config)
            .await
        {
            Ok(v) => v,
            Err(e) => {
                let failed = self
                    .db
                    .append_events(
                        &summary.id,
                        vec![
                            EventPayload::Error {
                                message: format!("failed to initialize sandbox: {e}"),
                            },
                            EventPayload::StatusChanged {
                                from: SessionStatus::Starting,
                                to: SessionStatus::Failed,
                            },
                        ],
                    )
                    .await;
                if let Ok(evs) = failed {
                    self.hub.publish(&evs);
                }
                if guest {
                    self.db.release_agent_share_slot(&summary.id).await?;
                }
                return Err(e);
            }
        };
        self.spawn_actor(
            ActorSpec {
                session_id: summary.id.clone(),
                config,
                created_by,
                status: SessionStatus::Starting,
                resume_native_session_id: None,
                harness,
                sandbox,
                policy: self.policy_for(access),
                scoped: access.is_some(),
            },
            reservation,
            grant,
        );
        Ok(summary)
    }

    /// Restarts a `Failed` session, resuming the agent's native session when possible.
    pub async fn resume_session(&self, id: &SessionId) -> CoreResult<SessionSummary> {
        // Reserve first: a concurrent resume or close of this session now fails instead
        // of racing this one.
        let reservation = match self.reserve(id) {
            Ok(r) => r,
            Err(_) => {
                let s = self.db.get_session(id).await?;
                return Err(CoreError::InvalidTransition {
                    from: s.status,
                    to: SessionStatus::Starting,
                });
            }
        };
        let summary = self.db.get_session(id).await?;
        summary.status.transition(SessionStatus::Starting)?;
        let harness = self.harness_for(&summary.config.harness_id, &summary.space_id)?;
        let access = self
            .db
            .scoped_policy(id)
            .await?
            .map(|(_, settings)| settings);
        let (sandbox, grant) = self
            .session_sandbox(&summary.id, &summary.space_id, &summary.config)
            .await?;
        let resume = summary
            .native_session_id
            .clone()
            .filter(|_| harness.capabilities().resume);
        let created_by = self
            .db
            .list_events(&summary.id, 0, 1)
            .await
            .ok()
            .and_then(|page| page.events.into_iter().next())
            .and_then(|ev| match ev.payload {
                EventPayload::SessionCreated { created_by, .. } => created_by,
                _ => None,
            });
        self.spawn_actor(
            ActorSpec {
                session_id: summary.id.clone(),
                config: summary.config.clone(),
                created_by,
                status: summary.status,
                resume_native_session_id: resume,
                harness,
                sandbox,
                policy: self.policy_for(access),
                scoped: access.is_some(),
            },
            reservation,
            grant,
        );
        Ok(summary)
    }

    /// Starts a turn. Fails with a conflict when the session is not `Idle`.
    pub async fn submit_prompt(
        &self,
        id: &SessionId,
        member: Option<MemberId>,
        prompt: Prompt,
    ) -> CoreResult<TurnId> {
        self.send(id, |reply| Command::Prompt {
            member,
            prompt,
            reply,
        })
        .await
    }

    /// Sends a prompt with Queue & Steer semantics (W2-3): starts a turn when idle,
    /// otherwise queues it, puts it next, or steers the running turn (degrading to
    /// cancel-and-resend when the harness cannot steer natively).
    pub async fn send_prompt(
        &self,
        id: &SessionId,
        member: Option<MemberId>,
        prompt: Prompt,
        mode: SubmitMode,
    ) -> CoreResult<SubmitOutcome> {
        self.send(id, |reply| Command::Send {
            member,
            prompt,
            mode,
            reply,
        })
        .await
    }

    /// Appends a goal / dispatch announcement to a session's stream. A live session
    /// appends it through its actor, so it is ordered with the session's own events
    /// and reaches subscribers; an ended session gets it written directly. Only
    /// payloads with [`EventPayload::is_announcement`] are accepted.
    pub async fn announce(&self, id: &SessionId, payload: EventPayload) -> CoreResult<()> {
        if !payload.is_announcement() {
            return Err(CoreError::InvalidInput(format!(
                "`{}` events are emitted by the session itself",
                payload.kind()
            )));
        }
        if let Some(tx) = self.live_sender(id) {
            let (reply, rx) = oneshot::channel();
            if tx
                .send(Command::Announce {
                    payload: payload.clone(),
                    reply,
                })
                .await
                .is_ok()
                && let Ok(res) = rx.await
            {
                return res;
            }
            // The actor exited between the lookup and the send: fall through.
        }
        self.db.get_session(id).await?;
        let events = self.db.append_events(id, vec![payload]).await?;
        // Subscribers of an ended session still get it live.
        self.hub.publish(&events);
        Ok(())
    }

    /// The session's queue, front first.
    pub async fn queue(&self, id: &SessionId) -> CoreResult<Vec<QueuedPrompt>> {
        self.send(id, |reply| Command::ListQueue { reply }).await
    }

    /// Withdraws a queued prompt before it runs.
    pub async fn withdraw_queued(
        &self,
        id: &SessionId,
        queued_id: QueuedPromptId,
        member: Option<MemberId>,
    ) -> CoreResult<()> {
        self.send(id, |reply| Command::Withdraw {
            queued_id,
            member,
            reply,
        })
        .await
    }

    /// Moves a queued prompt to `position` (0 = next; clamped to the end). Returns the
    /// new queue.
    pub async fn move_queued(
        &self,
        id: &SessionId,
        queued_id: QueuedPromptId,
        position: usize,
    ) -> CoreResult<Vec<QueuedPrompt>> {
        self.send(id, |reply| Command::MoveQueued {
            queued_id,
            position,
            reply,
        })
        .await
    }

    /// Resumes a queue paused by a cancel; starts the next prompt if the session is idle.
    pub async fn resume_queue(&self, id: &SessionId) -> CoreResult<()> {
        self.send(id, |reply| Command::ResumeQueue { reply }).await
    }

    /// Cancels the running turn; `TurnEnded { cancelled }` follows on the stream.
    pub async fn cancel_turn(&self, id: &SessionId) -> CoreResult<()> {
        self.send(id, |reply| Command::Cancel { reply }).await
    }

    /// Resolves a pending approval. Exactly one concurrent caller succeeds; the others
    /// get [`CoreError::ApprovalAlreadyResolved`].
    pub async fn resolve_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        member: Option<MemberId>,
    ) -> CoreResult<ApprovalRecord> {
        let stored = self.db.get_approval(approval_id).await?;
        if stored.record.status != om_core::approval::ApprovalStatus::Pending {
            return Err(CoreError::ApprovalAlreadyResolved(approval_id.to_string()));
        }
        let approval_id = approval_id.clone();
        self.send(&stored.record.session_id, |reply| {
            Command::ResolveApproval {
                approval_id,
                decision,
                member,
                reply,
            }
        })
        .await
    }

    /// Closes a session (terminal). Works for live and failed sessions.
    /// Asks a live actor to close its session. `None` when the actor is gone or is
    /// winding down after its harness failed (it refuses commands then), so the caller
    /// closes the stored session itself once the actor has let go of it.
    async fn close_live(
        &self,
        tx: &mpsc::Sender<Command>,
        id: &SessionId,
    ) -> Option<CoreResult<()>> {
        let (reply, rx) = oneshot::channel();
        tx.send(Command::Close { reply }).await.ok()?;
        match rx.await.ok()? {
            Ok(()) => Some(Ok(())),
            Err(e) => match self.db.get_session(id).await.map(|s| s.status) {
                Ok(SessionStatus::Failed) => None,
                _ => Some(Err(e)),
            },
        }
    }

    pub async fn close_session(&self, id: &SessionId) -> CoreResult<()> {
        if let Some(tx) = self.live_sender(id)
            && let Some(res) = self.close_live(&tx, id).await
        {
            return res;
        }
        // Actor exited concurrently (e.g., agent crashed to Failed): fall through to
        // close the non-live session cleanly.
        // Hold the slot so the session cannot be resumed while it is being closed. An
        // actor that is exiting still holds it for a moment, so retry briefly.
        let mut attempts = 0;
        let _reservation = loop {
            match self.reserve(id) {
                Ok(r) => break r,
                Err(_) => {
                    if let Some(tx) = self.live_sender(id)
                        && let Some(res) = self.close_live(&tx, id).await
                    {
                        return res;
                    }
                    attempts += 1;
                    if attempts >= CLOSE_RETRIES {
                        let s = self.db.get_session(id).await?;
                        return Err(CoreError::InvalidTransition {
                            from: s.status,
                            to: SessionStatus::Closed,
                        });
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            }
        };
        let s = self.db.get_session(id).await?;
        let events = self
            .db
            .append_events(
                id,
                vec![EventPayload::StatusChanged {
                    from: s.status,
                    to: s.status.transition(SessionStatus::Closed)?,
                }],
            )
            .await?;
        self.hub.publish(&events);
        Ok(())
    }

    /// Opens a gapless subscription to events with `seq > last_seq`.
    pub async fn subscribe(&self, id: &SessionId, last_seq: u64) -> CoreResult<Subscription> {
        // Fail fast for unknown sessions.
        self.db.get_session(id).await?;
        Subscription::open(self.db.clone(), &self.hub, id.clone(), last_seq).await
    }

    /// Whether the session currently has a running actor.
    pub fn is_live(&self, id: &SessionId) -> bool {
        self.live_sender(id).is_some()
    }

    /// Gracefully stops all live actors during server shutdown without permanently
    /// closing sessions (so interrupted sessions remain resumable after restart).
    pub async fn shutdown_all(&self) {
        let senders: Vec<mpsc::Sender<Command>> = {
            let map = self
                .live
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            map.values().filter_map(|e| e.tx.clone()).collect()
        };
        let mut waiters = Vec::with_capacity(senders.len());
        for tx in senders {
            let (reply, rx) = oneshot::channel();
            if tx.send(Command::Shutdown { reply }).await.is_ok() {
                waiters.push(rx);
            }
        }
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            futures::future::join_all(waiters),
        )
        .await;
    }
}
