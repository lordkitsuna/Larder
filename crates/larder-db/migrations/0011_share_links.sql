-- Share links (PLAN.md phase 9, D-035): anyone with the token reaches the
-- node, as its maker would through `scope_id` (the library's id, or the
-- id of the folder share the maker used). The link names the node, so it
-- follows moves and renames.
CREATE TABLE share_links (
    token text PRIMARY KEY CHECK (token ~ '^[0-9a-f]{32}$'),
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    scope_id uuid NOT NULL,
    node_id bigint NOT NULL,
    maker_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    kind text NOT NULL CHECK (kind IN ('download', 'upload')),
    password_hash text,
    expires_at timestamptz,
    views bigint NOT NULL DEFAULT 0,
    downloads bigint NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- A maker's links, and the link of an item.
CREATE INDEX share_links_maker ON share_links (maker_id);
CREATE INDEX share_links_node ON share_links (library_id, node_id);
