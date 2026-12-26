-- Two-factor sign-in (D-063): an authenticator app's secret, recovery
-- codes, and sign-ins waiting for their second step.

CREATE TABLE user_totp (
    user_id bigint PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    -- The secret the app shares; it must be readable to check codes.
    secret bytea NOT NULL CHECK (length(secret) = 20),
    -- NULL while being set up, until a code from the app confirms it.
    enabled_at timestamptz,
    -- The newest time step a code was accepted for. Only later steps are
    -- accepted, so each code works once.
    last_step bigint NOT NULL DEFAULT 0,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE recovery_codes (
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- BLAKE3 of the code's letters; the code itself is shown once.
    code_hash bytea NOT NULL CHECK (length(code_hash) = 32),
    used_at timestamptz,
    PRIMARY KEY (user_id, code_hash)
);

CREATE TABLE login_challenges (
    -- BLAKE3 of the random token in the sign-in cookie.
    token_hash bytea PRIMARY KEY CHECK (length(token_hash) = 32),
    user_id bigint NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL
);

CREATE INDEX login_challenges_expires_at ON login_challenges (expires_at);
