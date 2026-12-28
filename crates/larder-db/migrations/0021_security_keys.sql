-- Security keys as a second sign-in step beside the authenticator app
-- (D-071).

CREATE TABLE security_keys (
    id bigserial PRIMARY KEY,
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 100),
    -- The key's own id for this credential.
    credential_id bytea NOT NULL CHECK (length(credential_id) BETWEEN 1 AND 1023),
    -- The public key, a COSE_Key as the key gave it (re-encoded).
    public_key bytea NOT NULL CHECK (length(public_key) BETWEEN 1 AND 2048),
    -- The key's signature counter; 0 if it keeps none.
    sign_count bigint NOT NULL DEFAULT 0 CHECK (sign_count >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz,
    -- Per user: someone else's credential id can't block a registration.
    UNIQUE (user_id, credential_id)
);

-- A key being added: the challenge it must sign, one per user at a time.
CREATE TABLE key_registrations (
    user_id bigint PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    challenge bytea NOT NULL CHECK (length(challenge) = 32),
    expires_at timestamptz NOT NULL
);

-- The challenge a key must sign to finish this sign-in.
ALTER TABLE login_challenges
    ADD COLUMN key_challenge bytea CHECK (length(key_challenge) = 32);
