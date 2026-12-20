-- File contents: chunks, file versions and their chunk lists (PLAN.md step 4.1,
-- D-004 to D-006, D-017).

-- Chunks present in the chunk store. A row is inserted only after the chunk file
-- is durable (D-005); GC deletes the row before the file.
CREATE TABLE chunks (
    id bytea PRIMARY KEY CHECK (length(id) = 32),
    size integer NOT NULL CHECK (size > 0 AND size <= 16777216),
    created_at timestamptz NOT NULL DEFAULT now()
);

-- Chunks whose bytes were uploaded into a library (and checked against their
-- id). The upload check only reports these as present, and a file version may
-- only use these, so one library can't reach another's data by hash (D-006,
-- D-017).
CREATE TABLE library_chunks (
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    chunk_id bytea NOT NULL REFERENCES chunks (id) ON DELETE CASCADE,
    PRIMARY KEY (library_id, chunk_id)
);

-- One version of one file's content.
CREATE TABLE file_versions (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    size bigint NOT NULL CHECK (size >= 0),
    -- BLAKE3 over the ordered chunk ids: equal contents have equal hashes.
    content_hash bytea NOT NULL CHECK (length(content_hash) = 32),
    author_id bigint REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

-- A version's chunks in order. A chunk's length is the next offset minus its
-- own (the file size for the last one), so a byte range is found with one
-- index lookup on the primary key.
CREATE TABLE file_version_chunks (
    file_version_id bigint NOT NULL REFERENCES file_versions (id) ON DELETE CASCADE,
    chunk_offset bigint NOT NULL CHECK (chunk_offset >= 0),
    chunk_id bytea NOT NULL REFERENCES chunks (id),
    PRIMARY KEY (file_version_id, chunk_offset)
);

-- GC's reachability check and the foreign key's check when a chunk is deleted.
CREATE INDEX file_version_chunks_chunk ON file_version_chunks (chunk_id);

ALTER TABLE entries
    ADD FOREIGN KEY (file_version_id) REFERENCES file_versions (id);
