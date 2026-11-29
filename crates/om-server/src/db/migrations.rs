//! Embedded schema migrations, applied in order and tracked with `PRAGMA user_version`.

/// Each entry is one migration; index + 1 is the resulting `user_version`.
/// Never edit a released migration: append a new one instead.
pub(super) const MIGRATIONS: &[&str] = &[
    // v1: Phase 0 core schema.
    r#"
    CREATE TABLE spaces (
        id          TEXT PRIMARY KEY,
        name        TEXT NOT NULL,
        created_at  INTEGER NOT NULL
    );

    CREATE TABLE members (
        id            TEXT PRIMARY KEY,
        space_id      TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        display_name  TEXT NOT NULL,
        role          TEXT NOT NULL,
        created_at    INTEGER NOT NULL
    );
    CREATE INDEX members_space ON members(space_id);

    CREATE TABLE sessions (
        id                 TEXT PRIMARY KEY,
        space_id           TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        config             TEXT NOT NULL,
        status             TEXT NOT NULL,
        head_seq           INTEGER NOT NULL DEFAULT 0,
        native_session_id  TEXT,
        created_at         INTEGER NOT NULL,
        updated_at         INTEGER NOT NULL
    );
    CREATE INDEX sessions_space ON sessions(space_id, created_at DESC);

    CREATE TABLE events (
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        seq         INTEGER NOT NULL,
        ts          INTEGER NOT NULL,
        type        TEXT NOT NULL,
        payload     TEXT NOT NULL,
        PRIMARY KEY (session_id, seq)
    ) WITHOUT ROWID;

    CREATE TABLE approvals (
        id                  TEXT PRIMARY KEY,
        session_id          TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        harness_request_id  TEXT NOT NULL,
        tool_call_id        TEXT,
        title               TEXT NOT NULL,
        options             TEXT NOT NULL,
        status              TEXT NOT NULL,
        decision            TEXT,
        resolved_by         TEXT,
        created_at          INTEGER NOT NULL,
        resolved_at         INTEGER
    );
    CREATE INDEX approvals_session ON approvals(session_id, status);

    CREATE TABLE audit_logs (
        id      INTEGER PRIMARY KEY AUTOINCREMENT,
        ts      INTEGER NOT NULL,
        actor   TEXT,
        action  TEXT NOT NULL,
        target  TEXT,
        detail  TEXT
    );
    "#,
    // v2 (W1-2): registered repositories and per-session worktrees / scratch dirs.
    r#"
    CREATE TABLE workspaces (
        id              TEXT PRIMARY KEY,
        space_id        TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name            TEXT NOT NULL,
        repo_path       TEXT NOT NULL,
        git_common_dir  TEXT NOT NULL,
        default_branch  TEXT NOT NULL,
        created_at      INTEGER NOT NULL,
        UNIQUE (space_id, name)
    );

    CREATE TABLE worktrees (
        session_id    TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
        workspace_id  TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
        path          TEXT NOT NULL UNIQUE,
        branch        TEXT,
        base_commit   TEXT,
        git_dir       TEXT,
        home_path     TEXT,
        created_at    INTEGER NOT NULL,
        removed_at    INTEGER
    );
    CREATE INDEX worktrees_workspace ON worktrees(workspace_id);
    "#,
    // v3 (W1-3): approval policy metadata, remembered "always" rules and audit index.
    r#"
    ALTER TABLE approvals ADD COLUMN tool_kind TEXT;
    ALTER TABLE approvals ADD COLUMN locations TEXT;
    ALTER TABLE approvals ADD COLUMN auto_rule TEXT;

    CREATE TABLE approval_rules (
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        rule_key    TEXT NOT NULL,
        allow       INTEGER NOT NULL,
        option_kind TEXT NOT NULL,
        created_by  TEXT,
        created_at  INTEGER NOT NULL,
        PRIMARY KEY (session_id, rule_key)
    ) WITHOUT ROWID;

    CREATE INDEX audit_logs_target ON audit_logs(target, ts);
    "#,
    // v4 (W2-1): member disabling and hashed device tokens.
    r#"
    ALTER TABLE members ADD COLUMN disabled_at INTEGER;

    CREATE TABLE device_tokens (
        id            TEXT PRIMARY KEY,
        member_id     TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        token_hash    TEXT NOT NULL UNIQUE,
        label         TEXT NOT NULL,
        created_at    INTEGER NOT NULL,
        expires_at    INTEGER,
        last_used_at  INTEGER,
        revoked_at    INTEGER
    );
    CREATE INDEX device_tokens_member ON device_tokens(member_id);

    CREATE INDEX audit_logs_actor ON audit_logs(actor, ts);
    "#,
    // v5 (W4-1): schedules and their runs.
    r#"
    CREATE TABLE schedules (
        id           TEXT PRIMARY KEY,
        space_id     TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        name         TEXT NOT NULL,
        spec         TEXT NOT NULL,
        target       TEXT NOT NULL,
        created_by   TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        enabled      INTEGER NOT NULL,
        missed       TEXT NOT NULL,
        overlap      TEXT NOT NULL,
        next_run_at  INTEGER,
        last_run_at  INTEGER,
        created_at   INTEGER NOT NULL,
        updated_at   INTEGER NOT NULL,
        UNIQUE (space_id, name)
    );
    CREATE INDEX schedules_due ON schedules(next_run_at) WHERE enabled = 1;

    CREATE TABLE schedule_runs (
        id             TEXT PRIMARY KEY,
        schedule_id    TEXT NOT NULL REFERENCES schedules(id) ON DELETE CASCADE,
        scheduled_for  INTEGER NOT NULL,
        fired_at       INTEGER NOT NULL,
        outcome        TEXT NOT NULL,
        session_id     TEXT,
        manual         INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX schedule_runs_schedule ON schedule_runs(schedule_id, fired_at DESC);
    "#,
    // v6 (W4-1): goals and session-to-session dispatches.
    r#"
    CREATE TABLE goals (
        id            TEXT PRIMARY KEY,
        space_id      TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        session_id    TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        objective     TEXT NOT NULL,
        done_marker   TEXT NOT NULL,
        max_turns     INTEGER NOT NULL,
        turns_used    INTEGER NOT NULL DEFAULT 0,
        deadline_at   INTEGER,
        created_by    TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        status        TEXT NOT NULL,
        ended_reason  TEXT,
        created_at    INTEGER NOT NULL,
        updated_at    INTEGER NOT NULL
    );
    CREATE INDEX goals_session ON goals(session_id, created_at DESC);
    CREATE UNIQUE INDEX goals_one_active ON goals(session_id) WHERE status = 'active';

    CREATE TABLE dispatches (
        id               TEXT PRIMARY KEY,
        space_id         TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        from_session     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        to_session       TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        member_id        TEXT NOT NULL,
        depth            INTEGER NOT NULL,
        created_session  INTEGER NOT NULL,
        submit           TEXT NOT NULL,
        created_at       INTEGER NOT NULL
    );
    CREATE INDEX dispatches_from ON dispatches(from_session, created_at DESC);
    CREATE INDEX dispatches_to ON dispatches(to_session, created_at DESC);
    "#,
    // v7 (review P0-5): audit entries belong to a space. Existing rows are backfilled
    // from their target or actor (same rule as `audit::space_of`).
    r#"
    ALTER TABLE audit_logs ADD COLUMN space_id TEXT;
    UPDATE audit_logs SET space_id = COALESCE(
        (SELECT space_id FROM sessions WHERE id = audit_logs.target),
        (SELECT s.space_id FROM approvals a JOIN sessions s ON s.id = a.session_id
          WHERE a.id = audit_logs.target),
        (SELECT space_id FROM members WHERE id = audit_logs.target),
        (SELECT m.space_id FROM device_tokens t JOIN members m ON m.id = t.member_id
          WHERE t.id = audit_logs.target),
        (SELECT space_id FROM goals WHERE id = audit_logs.target),
        (SELECT space_id FROM schedules WHERE id = audit_logs.target),
        (SELECT space_id FROM dispatches WHERE id = audit_logs.target),
        (SELECT space_id FROM workspaces WHERE id = audit_logs.target),
        (SELECT space_id FROM members WHERE id = audit_logs.actor));
    CREATE INDEX audit_logs_space ON audit_logs(space_id, id DESC);
    CREATE INDEX audit_logs_space_target ON audit_logs(space_id, target, id DESC);
    "#,
    // v8: track the originating turn id on agent dispatches so per-turn fan-out limits
    // are immune to wall-clock steps and separate from manual dispatches.
    r#"
    ALTER TABLE dispatches ADD COLUMN from_turn_id TEXT;
    CREATE INDEX dispatches_from_turn ON dispatches(from_session, from_turn_id);
    "#,
    // v9: shared model credits, scoped to a space and funded in batches.
    r#"
    CREATE TABLE model_credit_batches (
        id          INTEGER PRIMARY KEY,
        space_id    TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        reference   TEXT NOT NULL,
        amount      INTEGER NOT NULL CHECK (amount > 0),
        remaining   INTEGER NOT NULL CHECK (remaining BETWEEN 0 AND amount),
        expires_at  INTEGER,
        created_at  INTEGER NOT NULL,
        UNIQUE (space_id, reference)
    ) STRICT;
    CREATE INDEX model_credit_active_batches ON model_credit_batches(space_id, expires_at)
        WHERE remaining > 0;

    CREATE TABLE model_credit_debt (
        space_id    TEXT PRIMARY KEY REFERENCES spaces(id) ON DELETE CASCADE,
        units       INTEGER NOT NULL CHECK (units >= 0)
    ) STRICT;

    CREATE TABLE model_credit_members (
        member_id   TEXT PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
        committed   INTEGER NOT NULL DEFAULT 0 CHECK (committed >= 0),
        cap         INTEGER CHECK (cap >= 0)
    ) STRICT;

    CREATE TABLE model_credit_calls (
        id          TEXT PRIMARY KEY,
        space_id    TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
        member_id   TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
        session_id  TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
        turn_id     TEXT NOT NULL,
        provider    TEXT NOT NULL,
        model       TEXT NOT NULL,
        reserved    INTEGER NOT NULL CHECK (reserved > 0),
        charged     INTEGER CHECK (charged >= 0),
        state       TEXT NOT NULL CHECK (state IN ('held', 'measured', 'rejected', 'unverified')),
        usage       TEXT,
        created_at  INTEGER NOT NULL,
        settled_at  INTEGER
    ) STRICT;
    CREATE INDEX model_credit_calls_space ON model_credit_calls(space_id, id DESC);
    CREATE INDEX model_credit_calls_member ON model_credit_calls(space_id, member_id, id DESC);

    CREATE TABLE model_credit_holds (
        call_id     TEXT NOT NULL REFERENCES model_credit_calls(id) ON DELETE CASCADE,
        batch_id    INTEGER NOT NULL REFERENCES model_credit_batches(id) ON DELETE CASCADE,
        units       INTEGER NOT NULL CHECK (units > 0),
        PRIMARY KEY (call_id, batch_id)
    ) STRICT;
    "#,
    // v10–v12: invitations, scoped session access, and space conversations.
    include_str!("migrations/team_invites.sql"),
    include_str!("migrations/session_sharing.sql"),
    include_str!("migrations/team.sql"),
    include_str!("migrations/agent_shares.sql"),
    include_str!("migrations/usage_dashboard.sql"),
    include_str!("migrations/artifacts.sql"),
    include_str!("migrations/issues.sql"),
    include_str!("migrations/schedule_execution.sql"),
    include_str!("migrations/attention.sql"),
    include_str!("migrations/session_branches.sql"),
];
