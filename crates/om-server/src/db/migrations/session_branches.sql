CREATE TABLE session_branches (
    child_id      TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    source_id     TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    turn_id       TEXT NOT NULL,
    turn_number   INTEGER NOT NULL,
    mode          TEXT NOT NULL CHECK(mode IN ('fork', 'rerun')),
    created_by    TEXT NOT NULL REFERENCES members(id),
    request_id    TEXT NOT NULL,
    request_hash  TEXT NOT NULL,
    history       TEXT NOT NULL,
    truncated     INTEGER NOT NULL,
    base_commit   TEXT,
    first_prompt  TEXT,
    first_claimed INTEGER NOT NULL DEFAULT 0,
    UNIQUE(source_id, created_by, request_id),
    CHECK(source_id <> child_id)
);
CREATE INDEX branch_turn_events ON events(session_id, json_extract(payload, '$.turn_id'), type, seq)
    WHERE type IN ('prompt_submitted', 'turn_ended');
CREATE INDEX branch_replay_events ON events(session_id, seq)
    WHERE type IN ('prompt_submitted','prompt_steered','agent_message_chunk');
