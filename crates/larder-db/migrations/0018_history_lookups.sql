-- The history page (PLAN.md step 13.6, D-061): the entries a change made,
-- and the changes that touched a name.
CREATE INDEX entries_valid_from ON entries (library_id, valid_from);
CREATE INDEX entry_history_valid_from ON entry_history (library_id, valid_from);
CREATE INDEX entry_history_name_trgm ON entry_history USING gin (name gin_trgm_ops);
