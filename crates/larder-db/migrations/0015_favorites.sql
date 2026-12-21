-- Favorites (PLAN.md step 11.4, D-050): items a user starred. `scope_id` is
-- what they reached the item through, a library or a folder share, as for
-- share links; `library_id` the library holding it. Rows of items deleted
-- stay (a restored item is starred again) and are not listed.

CREATE TABLE favorites (
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    scope_id uuid NOT NULL,
    node_id bigint NOT NULL,
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, scope_id, node_id)
);
