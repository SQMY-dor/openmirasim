-- A missing policy retains the behavior of sessions created through the legacy API.
CREATE TABLE session_access (
    session_id TEXT PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL REFERENCES members(id),
    private INTEGER NOT NULL CHECK (private IN (0, 1)),
    shared INTEGER NOT NULL CHECK (shared IN (0, 1)),
    requester_approvals_only INTEGER NOT NULL CHECK (requester_approvals_only IN (0, 1)),
    CHECK (shared = 0 OR (private = 0 AND requester_approvals_only = 0))
);
CREATE TABLE session_control_requests (
    session_id TEXT NOT NULL REFERENCES session_access(session_id) ON DELETE CASCADE,
    member_id TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    granted INTEGER NOT NULL DEFAULT 0 CHECK (granted IN (0, 1)),
    PRIMARY KEY (session_id, member_id)
) WITHOUT ROWID;
