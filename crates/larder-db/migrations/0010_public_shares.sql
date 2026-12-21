-- Libraries shared with every user of the instance (PLAN.md step 8.4,
-- D-034): at most one permission per library.
CREATE TABLE library_public_shares (
    library_id uuid PRIMARY KEY REFERENCES libraries (id) ON DELETE CASCADE,
    permission text NOT NULL CHECK (permission IN ('r', 'rw')),
    created_at timestamptz NOT NULL DEFAULT now()
);
