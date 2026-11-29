CREATE TABLE team_invites (
    id                 TEXT PRIMARY KEY,
    space_id           TEXT NOT NULL REFERENCES spaces(id) ON DELETE CASCADE,
    code_hash          TEXT NOT NULL UNIQUE,
    role               TEXT NOT NULL CHECK (role IN ('viewer', 'member', 'admin', 'owner')),
    requires_approval  INTEGER NOT NULL CHECK (requires_approval IN (0, 1)),
    max_uses           INTEGER NOT NULL CHECK (max_uses BETWEEN 1 AND 30),
    uses               INTEGER NOT NULL DEFAULT 0 CHECK (uses BETWEEN 0 AND max_uses),
    created_by         TEXT NOT NULL REFERENCES members(id) ON DELETE CASCADE,
    -- Retain the issuing token id even if an expired/revoked device is later pruned.
    created_with       TEXT NOT NULL,
    created_at         INTEGER NOT NULL,
    expires_at         INTEGER NOT NULL,
    revoked_at         INTEGER
) STRICT;
CREATE INDEX team_invites_space ON team_invites(space_id, created_at DESC);

CREATE TABLE team_join_requests (
    id                 TEXT PRIMARY KEY,
    invite_id          TEXT NOT NULL REFERENCES team_invites(id) ON DELETE CASCADE,
    claim_hash         TEXT NOT NULL UNIQUE,
    display_name       TEXT NOT NULL,
    status             TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'denied', 'claimed')),
    created_at         INTEGER NOT NULL,
    decided_by         TEXT REFERENCES members(id),
    decided_with       TEXT,
    CHECK ((decided_by IS NULL) = (decided_with IS NULL))
) STRICT;
CREATE INDEX team_join_invite ON team_join_requests(invite_id, status);
