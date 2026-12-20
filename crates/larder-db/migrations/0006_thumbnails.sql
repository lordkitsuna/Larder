-- The thumbnail sweep (D-030) asks which content hashes some version still
-- has.
CREATE INDEX file_versions_content_hash ON file_versions (content_hash);
