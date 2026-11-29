CREATE TABLE team_assistants (
    id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    instructions TEXT NOT NULL,
    harness_id TEXT NOT NULL,
    model TEXT,
    workspace_id TEXT REFERENCES workspaces(id) ON DELETE SET NULL,
    disabled INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1))
) STRICT;

CREATE UNIQUE INDEX team_active_assistant_names
    ON team_assistants(space_id, name COLLATE NOCASE) WHERE disabled = 0;

CREATE TABLE team_settings (
    space_id TEXT PRIMARY KEY REFERENCES spaces(id) ON DELETE CASCADE,
    coordinator_id TEXT REFERENCES team_assistants(id) ON DELETE SET NULL
) STRICT;

CREATE TABLE team_rooms (
    id TEXT PRIMARY KEY,
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    room_key TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('channel', 'direct', 'mira', 'assistant')),
    title TEXT NOT NULL,
    owner_id TEXT REFERENCES members(id),
    peer_id TEXT REFERENCES members(id),
    assistant_id TEXT REFERENCES team_assistants(id),
    created_at INTEGER NOT NULL,
    UNIQUE (space_id, room_key),
    CHECK (
        (kind = 'channel' AND owner_id IS NULL AND peer_id IS NULL AND assistant_id IS NULL) OR
        (kind = 'direct' AND owner_id IS NOT NULL AND peer_id IS NOT NULL AND assistant_id IS NULL) OR
        (kind = 'mira' AND owner_id IS NOT NULL AND peer_id IS NULL AND assistant_id IS NULL) OR
        (kind = 'assistant' AND owner_id IS NOT NULL AND peer_id IS NULL AND assistant_id IS NOT NULL)
    )
) STRICT;

CREATE TABLE team_messages (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL REFERENCES team_rooms(id) ON DELETE CASCADE,
    thread_id TEXT REFERENCES team_messages(id) ON DELETE CASCADE,
    speaker TEXT NOT NULL CHECK (speaker IN ('member', 'mira', 'assistant')),
    author_name TEXT NOT NULL,
    member_id TEXT REFERENCES members(id),
    assistant_id TEXT REFERENCES team_assistants(id),
    text TEXT NOT NULL,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    client_ref TEXT,
    request_json TEXT,
    created_at INTEGER NOT NULL
) STRICT;

CREATE INDEX team_message_threads ON team_messages(room_id, thread_id, id);
CREATE UNIQUE INDEX team_message_idempotency ON team_messages(room_id, member_id, client_ref)
    WHERE client_ref IS NOT NULL;

CREATE TABLE team_bot_requests (
    message_id TEXT PRIMARY KEY REFERENCES team_messages(id) ON DELETE CASCADE,
    mode TEXT NOT NULL CHECK (mode IN ('chat', 'delegate')),
    assistant_id TEXT REFERENCES team_assistants(id),
    text TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'done'))
) STRICT;

CREATE TABLE team_tasks (
    id TEXT PRIMARY KEY,
    room_id TEXT NOT NULL REFERENCES team_rooms(id) ON DELETE CASCADE,
    thread_id TEXT NOT NULL REFERENCES team_messages(id) ON DELETE CASCADE,
    origin_thread_id TEXT NOT NULL REFERENCES team_messages(id) ON DELETE CASCADE,
    requester_id TEXT NOT NULL REFERENCES members(id),
    assistant_id TEXT NOT NULL REFERENCES team_assistants(id),
    assistant_name TEXT NOT NULL,
    profile_json TEXT NOT NULL,
    title TEXT NOT NULL,
    session_id TEXT REFERENCES sessions(id) ON DELETE SET NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'running', 'waiting', 'completed', 'failed')),
    result TEXT,
    archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1)),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
) STRICT;

CREATE INDEX team_tasks_room ON team_tasks(room_id, id);
CREATE INDEX team_tasks_threads ON team_tasks(room_id, requester_id, origin_thread_id);

CREATE TABLE team_task_inputs (
    id TEXT PRIMARY KEY,
    task_id TEXT NOT NULL REFERENCES team_tasks(id) ON DELETE CASCADE,
    text TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('queued', 'running', 'done')),
    UNIQUE (task_id, id)
) STRICT;

CREATE INDEX team_task_input_queue ON team_task_inputs(task_id, state, id);
CREATE UNIQUE INDEX team_task_input_running ON team_task_inputs(task_id) WHERE state = 'running';

CREATE TABLE team_revisions (
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    audience TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (space_id, audience)
) STRICT;
