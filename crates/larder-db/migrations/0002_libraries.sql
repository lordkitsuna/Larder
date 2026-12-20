-- Libraries and their file tree (PLAN.md step 3.1, D-003, D-015).

CREATE TABLE libraries (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    owner_id bigint NOT NULL REFERENCES users (id),
    -- Same rule as larder_core::EntryName.
    name text NOT NULL
        CHECK (name NOT IN ('', '.', '..') AND name !~ '[\x01-\x1f\x7f/]'
               AND octet_length(name) <= 255),
    -- Last change sequence number; the next change takes head_seq + 1 by
    -- updating this row, which also serialises changes per library (D-015).
    head_seq bigint NOT NULL,
    root_node_id bigint NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now(),
    -- Set when the owner deletes the library; its rows are purged later.
    deleted_at timestamptz
);

-- An owner's live libraries have distinct names.
CREATE UNIQUE INDEX libraries_owner_name ON libraries (owner_id, name)
    WHERE deleted_at IS NULL;

-- One row per change of a library's tree: the history list.
CREATE TABLE library_changes (
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    seq bigint NOT NULL,
    author_id bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    description text NOT NULL,
    PRIMARY KEY (library_id, seq)
);

-- Stable ids of files and folders; a node keeps its id across renames and moves.
CREATE SEQUENCE node_ids AS bigint;

-- The live tree: only what exists now (D-003).
CREATE TABLE entries (
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    node_id bigint NOT NULL,
    -- NULL only for the library's root folder.
    parent_node_id bigint,
    name text NOT NULL,
    is_folder boolean NOT NULL,
    -- The file's content; set for files, NULL for folders. References
    -- file_versions from phase 4 on.
    file_version_id bigint,
    -- Change that created this row.
    valid_from bigint NOT NULL,
    PRIMARY KEY (library_id, node_id),
    -- No foreign key from parent_node_id to entries: its per-row checks made
    -- moving a large subtree to history several times slower (D-015). The
    -- service keeps every live row's parent live, and tests check it.
    CHECK (is_folder = (file_version_id IS NULL)),
    CHECK (
        (parent_node_id IS NULL AND name = '' AND is_folder)
        OR (parent_node_id IS NOT NULL
            AND name NOT IN ('', '.', '..') AND name !~ '[\x01-\x1f\x7f/]'
            AND octet_length(name) <= 255)
    )
);

-- Folder listings in name order, unique names within a folder, and the
-- foreign key's lookups of children.
CREATE UNIQUE INDEX entries_children ON entries (library_id, parent_node_id, name);
-- One root per library.
CREATE UNIQUE INDEX entries_root ON entries (library_id) WHERE parent_node_id IS NULL;

-- Former versions of entries: append-only (D-003). A row was live for changes
-- valid_from <= seq < valid_to.
-- No foreign key to libraries (a per-row check on every moved row, D-015):
-- purging a library deletes its history explicitly.
CREATE TABLE entry_history (
    library_id uuid NOT NULL,
    node_id bigint NOT NULL,
    parent_node_id bigint,
    name text NOT NULL,
    is_folder boolean NOT NULL,
    file_version_id bigint,
    valid_from bigint NOT NULL,
    valid_to bigint NOT NULL,
    CHECK (valid_from < valid_to)
);

-- Trash and snapshots list a folder's former children; file history follows a node.
CREATE INDEX entry_history_children ON entry_history (library_id, parent_node_id);
CREATE INDEX entry_history_node ON entry_history (library_id, node_id);
