-- Per-user storage quotas (PLAN.md step 11.1, D-047): bytes of current files
-- in the libraries the user owns; NULL is no quota.

ALTER TABLE users
    ADD COLUMN quota_bytes bigint CHECK (quota_bytes IS NULL OR quota_bytes >= 0);
