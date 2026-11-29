CREATE INDEX model_credit_calls_space_period
    ON model_credit_calls(space_id, created_at DESC, id DESC);
CREATE INDEX model_credit_calls_member_period
    ON model_credit_calls(space_id, member_id, created_at DESC, id DESC);
