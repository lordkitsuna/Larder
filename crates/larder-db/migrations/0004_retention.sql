-- Retention and space accounting (PLAN.md step 6.5, D-022, D-027).

-- Days old versions and snapshots are kept; at least the 30 days deleted
-- entries stay in the trash. NULL keeps everything, deleted entries too.
ALTER TABLE libraries
    ADD COLUMN history_days integer DEFAULT 365
        CHECK (history_days IS NULL OR history_days >= 30);

-- Bytes the chunk file takes, compressed or not (D-026); NULL for chunks
-- recorded before this column existed (then `size` is the best guess).
ALTER TABLE chunks
    ADD COLUMN stored_size integer CHECK (stored_size > 0);

-- Pruning finds history rows by the change that ended them.
CREATE INDEX entry_history_ended ON entry_history (library_id, valid_to);
