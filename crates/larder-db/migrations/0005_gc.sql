-- The GC sweep (PLAN.md step 6.5, D-027).

-- Deleting a file version checks the foreign key from entries; without an
-- index that is a scan of entries per deleted version.
CREATE INDEX entries_file_version ON entries (file_version_id)
    WHERE file_version_id IS NOT NULL;
