CREATE TABLE agent_shares (
    id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    assistant_id TEXT NOT NULL REFERENCES team_assistants(id) ON DELETE CASCADE,
    profile_hash TEXT NOT NULL,
    secret_hash TEXT NOT NULL UNIQUE,
    created_by TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    created_with TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    max_sessions INTEGER NOT NULL CHECK (max_sessions BETWEEN 1 AND 16),
    sessions_used INTEGER NOT NULL DEFAULT 0 CHECK (sessions_used BETWEEN 0 AND max_sessions),
    revoked_at INTEGER
) STRICT;
CREATE INDEX agent_shares_space ON agent_shares(space_id, created_at DESC);

CREATE TABLE agent_share_sessions (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    share_id TEXT NOT NULL REFERENCES agent_shares(id) ON DELETE CASCADE
) STRICT;
CREATE INDEX agent_share_sessions_share ON agent_share_sessions(share_id);
