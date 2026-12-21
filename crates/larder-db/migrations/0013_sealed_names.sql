-- Names of encrypted libraries' entries (PLAN.md step 10.2, D-040). Entries
-- there are named by the keyed hash of their name; this maps each hash to
-- the name sealed under the library key, once per library: equal names
-- have equal hashes, so one sealed copy serves live entries, trash and
-- history alike. The browser checks each opened name against its hash.
CREATE TABLE sealed_names (
    library_id uuid NOT NULL REFERENCES libraries (id) ON DELETE CASCADE,
    name_hash text NOT NULL CHECK (name_hash ~ '^[0-9a-f]{64}$'),
    -- Nonce, padded name, tag: 56 to 296 bytes.
    sealed bytea NOT NULL CHECK (octet_length(sealed) BETWEEN 56 AND 296),
    PRIMARY KEY (library_id, name_hash)
);
