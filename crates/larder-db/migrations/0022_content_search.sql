-- Full-text search of file contents (PLAN.md step 15.1, D-091).

-- The server's search language (one row). `simple` is "any language":
-- exact words, no stemming. Changing it reindexes everything (15.4).
CREATE TABLE search_settings (
    only_row boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    language regconfig NOT NULL DEFAULT 'simple'
);
INSERT INTO search_settings DEFAULT VALUES;

-- The text of each content indexed, by content hash: copies of a file
-- are indexed once. `body` is the text indexed (at most 1 MiB), kept for
-- snippets and for reindexing in another language.
CREATE TABLE content_text (
    content_hash bytea PRIMARY KEY CHECK (length(content_hash) = 32),
    body text NOT NULL,
    language regconfig NOT NULL,
    document tsvector NOT NULL,
    indexed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX content_text_document ON content_text USING gin (document);
-- More words in the statistics, so a rare word is known to be rare and
-- found through the index, not by reading the newest contents first.
ALTER TABLE content_text ALTER COLUMN document SET STATISTICS 1000;
-- Search shows the newest contents first; for common words, read in this
-- order until enough of the user's files are found.
CREATE INDEX content_text_indexed_at ON content_text (indexed_at DESC);

-- File versions waiting to be indexed: each one a live file of a library
-- that isn't encrypted was given. `seq` grows each time a version is
-- queued again, so the indexer takes off only what it read, and takes
-- the newest first. No foreign key: its check would run once per row;
-- maintenance deletes rows whose version is gone.
CREATE SEQUENCE search_queue_seq;
CREATE TABLE search_queue (
    file_version_id bigint PRIMARY KEY,
    seq bigint NOT NULL DEFAULT nextval('search_queue_seq')
);
CREATE INDEX search_queue_newest ON search_queue (seq DESC);

-- Queues the versions of the files a statement wrote. Once per statement,
-- over its rows together: a copy of many files costs one insert of their
-- rows, not a trigger call per row (D-015).
CREATE FUNCTION queue_for_search() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO search_queue (file_version_id)
    SELECT DISTINCT a.file_version_id
    FROM written a
    JOIN libraries l ON l.id = a.library_id AND NOT l.encrypted
    WHERE a.file_version_id IS NOT NULL
    ON CONFLICT (file_version_id) DO UPDATE SET seq = nextval('search_queue_seq');
    RETURN NULL;
END
$$;

CREATE TRIGGER entries_search_insert AFTER INSERT ON entries
    REFERENCING NEW TABLE AS written
    FOR EACH STATEMENT EXECUTE FUNCTION queue_for_search();
CREATE TRIGGER entries_search_update AFTER UPDATE ON entries
    REFERENCING NEW TABLE AS written
    FOR EACH STATEMENT EXECUTE FUNCTION queue_for_search();

-- Files there before this migration are indexed after it, a batch at a
-- time.
INSERT INTO search_queue (file_version_id)
SELECT DISTINCT e.file_version_id
FROM entries e
JOIN libraries l ON l.id = e.library_id AND NOT l.encrypted
WHERE e.file_version_id IS NOT NULL;
