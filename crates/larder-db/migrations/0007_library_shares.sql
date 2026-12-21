-- Libraries shared with users (PLAN.md step 8.1, D-031). Groups (8.2) and
-- folders (8.3) get their own tables.
CREATE TABLE library_shares (
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    permission text NOT NULL CHECK (permission IN ('r', 'rw')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, user_id)
);

-- "Shared with me".
CREATE INDEX library_shares_user ON library_shares (user_id);
