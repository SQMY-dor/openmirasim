CREATE TABLE space_issues (
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    number INTEGER NOT NULL CHECK (number > 0),
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('open', 'in_progress', 'review', 'completed')),
    created_by TEXT NOT NULL REFERENCES members(id),
    assignee_id TEXT REFERENCES members(id) ON DELETE SET NULL,
    due_date TEXT,
    source_json TEXT CHECK (source_json IS NULL OR json_valid(source_json)),
    dispatch_message_id TEXT UNIQUE REFERENCES team_messages(id),
    version INTEGER NOT NULL DEFAULT 1,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (space_id, number)
) STRICT;

CREATE INDEX space_issues_assignee ON space_issues(space_id, assignee_id, number DESC);

-- A topic can contain several separate bot requests. Link each task to its
-- exact request so a later conversation cannot be counted as issue work.
ALTER TABLE team_tasks ADD COLUMN request_message_id TEXT REFERENCES team_messages(id) ON DELETE SET NULL;
CREATE INDEX team_task_request ON team_tasks(request_message_id);
