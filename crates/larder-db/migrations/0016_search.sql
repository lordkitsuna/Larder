-- Name search (PLAN.md step 13.3, D-058): names containing a term, found
-- through a trigram index. pg_trgm is a trusted extension, so the
-- database's owner may create it.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE INDEX entries_name_trgm ON entries USING gin (name gin_trgm_ops);
