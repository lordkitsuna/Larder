-- A chunk of an encrypted library is sealed in the browser: a chunk of the
-- chunker's 16 MiB maximum grows by its 24-byte nonce and 16-byte tag
-- (D-041, D-065).
ALTER TABLE chunks
    DROP CONSTRAINT chunks_size_check,
    ADD CONSTRAINT chunks_size_check CHECK (size > 0 AND size <= 16777216 + 40);
