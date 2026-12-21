-- Folders shared with users or groups (PLAN.md step 8.3, D-033). The share
-- names the folder's node, so moving or renaming the folder keeps it; while
-- the folder is deleted the share leads nowhere. Recipients address the
-- share by its id where they would use a library id.
CREATE TABLE folder_shares (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    node_id bigint NOT NULL,
    user_id bigint REFERENCES users (id) ON DELETE CASCADE,
    group_id bigint REFERENCES groups (id) ON DELETE CASCADE,
    permission text NOT NULL CHECK (permission IN ('r', 'rw')),
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((user_id IS NULL) <> (group_id IS NULL))
);

CREATE UNIQUE INDEX folder_shares_to_user ON folder_shares (library_id, node_id, user_id)
    WHERE user_id IS NOT NULL;
CREATE UNIQUE INDEX folder_shares_to_group ON folder_shares (library_id, node_id, group_id)
    WHERE group_id IS NOT NULL;

-- "Shared with me" and a group's page.
CREATE INDEX folder_shares_user ON folder_shares (user_id);
CREATE INDEX folder_shares_group ON folder_shares (group_id);
