CREATE TABLE attention_receipts (
    space_id TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    member_id TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    item_id TEXT NOT NULL,
    revision TEXT NOT NULL,
    state TEXT NOT NULL CHECK (state IN ('read', 'dismissed')),
    PRIMARY KEY (space_id, member_id, item_id)
) WITHOUT ROWID;

-- Keep the list of a member's finished turns independent of transcript size.
-- The transcript remains the authority; prompt_seq points at the original text.
CREATE TABLE attention_turns (
    session_id TEXT NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
    turn_id TEXT NOT NULL,
    member_id TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    prompt_seq INTEGER NOT NULL,
    reason TEXT NOT NULL,
    at INTEGER NOT NULL,
    PRIMARY KEY (session_id, turn_id)
) WITHOUT ROWID;
CREATE INDEX attention_turn_member ON attention_turns(member_id, at DESC);
CREATE INDEX attention_assigned_issue ON space_issues(space_id, assignee_id, updated_at DESC)
    WHERE status<>'completed';
CREATE INDEX attention_prompt_turn ON events(session_id, json_extract(payload,'$.turn_id'))
    WHERE type='prompt_submitted';
CREATE INDEX attention_task_requester ON team_tasks(requester_id, updated_at DESC)
    WHERE archived=0 AND status IN ('completed','failed');
CREATE INDEX attention_task_session ON team_tasks(session_id, requester_id) WHERE session_id IS NOT NULL;
CREATE INDEX attention_authored_topics ON team_messages(member_id, room_id, id)
    WHERE thread_id IS NULL AND speaker='member';
CREATE INDEX attention_pending_approvals ON approvals(created_at DESC, id) WHERE status='pending';

CREATE VIEW attention_turn_source AS
    SELECT ended.session_id, json_extract(ended.payload,'$.turn_id') AS turn_id,
           member.id AS member_id, submitted.seq AS prompt_seq,
           json_extract(ended.payload,'$.stop_reason') AS reason, ended.ts AS at, ended.seq
    FROM events ended
    JOIN events submitted ON submitted.session_id=ended.session_id AND submitted.type='prompt_submitted'
        AND json_extract(submitted.payload,'$.turn_id')=json_extract(ended.payload,'$.turn_id')
    JOIN sessions s ON s.id=ended.session_id
    JOIN members member ON member.id=json_extract(submitted.payload,'$.member_id') AND member.space_id=s.space_id
    WHERE ended.type='turn_ended';

INSERT OR IGNORE INTO attention_turns(session_id, turn_id, member_id, prompt_seq, reason, at)
    SELECT session_id, turn_id, member_id, prompt_seq, reason, at FROM attention_turn_source;
CREATE TRIGGER attention_record_turn AFTER INSERT ON events WHEN NEW.type='turn_ended'
BEGIN
    INSERT OR IGNORE INTO attention_turns(session_id, turn_id, member_id, prompt_seq, reason, at)
        SELECT session_id, turn_id, member_id, prompt_seq, reason, at FROM attention_turn_source
        WHERE session_id=NEW.session_id AND seq=NEW.seq;
END;
