-- Encrypted libraries (PLAN.md step 10.1, D-007, D-039). The server keeps
-- what the browser needs to turn the password into the library key, never
-- the password or the key itself.

ALTER TABLE libraries ADD COLUMN encrypted boolean NOT NULL DEFAULT false;

CREATE TABLE library_keys (
    library_id uuid PRIMARY KEY REFERENCES libraries (id) ON DELETE CASCADE,
    -- Argon2id salt and costs for the password.
    salt bytea NOT NULL CHECK (octet_length(salt) = 16),
    kdf_memory_kib integer NOT NULL CHECK (kdf_memory_kib >= 8),
    kdf_iterations integer NOT NULL CHECK (kdf_iterations >= 1),
    kdf_parallelism integer NOT NULL CHECK (kdf_parallelism >= 1),
    -- The library key sealed under the password's key: nonce, key, tag.
    wrapped_key bytea NOT NULL CHECK (octet_length(wrapped_key) = 72),
    -- A one-way fingerprint of the library key: a new password must wrap
    -- the same key (checked when the password changes).
    key_check bytea NOT NULL CHECK (octet_length(key_check) = 32),
    updated_at timestamptz NOT NULL DEFAULT now()
);
