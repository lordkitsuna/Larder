-- Administration of content search (D-093): an off switch, and when the
-- index was last rebuilt (texts indexed before then are read again).
ALTER TABLE search_settings
    ADD COLUMN enabled boolean NOT NULL DEFAULT true,
    ADD COLUMN rebuilt_at timestamptz NOT NULL DEFAULT '-infinity';

-- When each text was last read, against `rebuilt_at`: `indexed_at`, when
-- it was first indexed, orders results and stays as it is when a text
-- is read again.
ALTER TABLE content_text ADD COLUMN read_at timestamptz NOT NULL DEFAULT clock_timestamp();

-- File versions whose words couldn't be indexed, and why: shown to
-- administrators, not tried again until the file changes or the index
-- is rebuilt.
CREATE TABLE search_failures (
    file_version_id bigint PRIMARY KEY,
    reason text NOT NULL,
    failed_at timestamptz NOT NULL DEFAULT clock_timestamp()
);
CREATE INDEX search_failures_newest ON search_failures (failed_at DESC);
