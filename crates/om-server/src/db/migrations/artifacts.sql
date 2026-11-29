CREATE TABLE team_artifacts (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    source_path TEXT NOT NULL,
    title TEXT NOT NULL,
    current_version INTEGER NOT NULL CHECK (current_version > 0),
    UNIQUE (session_id, source_path)
);

CREATE TABLE team_artifact_versions (
    artifact_id TEXT NOT NULL REFERENCES team_artifacts(id) ON DELETE CASCADE,
    version INTEGER NOT NULL CHECK (version > 0),
    published_by TEXT NOT NULL REFERENCES members(id),
    author_name TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    notes TEXT NOT NULL,
    labels TEXT NOT NULL,
    size INTEGER NOT NULL CHECK (size BETWEEN 0 AND 1048576),
    media_type TEXT NOT NULL,
    content BLOB NOT NULL CHECK (length(content) = size),
    PRIMARY KEY (artifact_id, version)
) WITHOUT ROWID;
