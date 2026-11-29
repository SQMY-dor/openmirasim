-- Schedule history follows a delivery's queue id to its turn id. Only lifecycle
-- events need indexes, regardless of how many text or tool chunks a session has.
CREATE INDEX events_schedule_queue_removal
    ON events(session_id, json_extract(payload, '$.queued_id'))
    WHERE type='queue_item_removed';
CREATE INDEX events_schedule_turn_end
    ON events(session_id, json_extract(payload, '$.turn_id'))
    WHERE type='turn_ended';
CREATE INDEX events_schedule_last_prompt
    ON events(session_id, seq DESC)
    WHERE type='prompt_submitted';
