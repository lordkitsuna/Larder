-- Groups and libraries shared with them (PLAN.md step 8.2, D-032).
CREATE TABLE groups (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- Trimmed, 1-80 characters, no control characters.
    name text NOT NULL
        CHECK (name = btrim(name) AND length(name) BETWEEN 1 AND 80
               AND name !~ '[\x01-\x1f\x7f]'),
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Group names are unique, whatever their case, so a name picks one group.
CREATE UNIQUE INDEX groups_name ON groups (lower(name));

CREATE TABLE group_members (
    group_id bigint NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role text NOT NULL CHECK (role IN ('owner', 'admin', 'member')),
    added_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (group_id, user_id)
);

-- A user's groups, and the access check's join.
CREATE INDEX group_members_user ON group_members (user_id);

-- One owner per group.
CREATE UNIQUE INDEX group_members_owner ON group_members (group_id) WHERE role = 'owner';

CREATE TABLE group_library_shares (
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    group_id bigint NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    permission text NOT NULL CHECK (permission IN ('r', 'rw')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (library_id, group_id)
);

-- A group's libraries.
CREATE INDEX group_library_shares_group ON group_library_shares (group_id);
