-- Administrative login material only; never a schedulable provider account.
CREATE TABLE google_account_profiles (
    id text PRIMARY KEY,
    email text NOT NULL UNIQUE CHECK (email = lower(email) AND length(email) BETWEEN 3 AND 254),
    revision bigint NOT NULL DEFAULT 1 CHECK (revision > 0),
    password text NOT NULL CHECK (octet_length(password) BETWEEN 1 AND 1024),
    mfa_secret text NOT NULL CHECK (length(mfa_secret) BETWEEN 16 AND 128),
    notes text NOT NULL DEFAULT '' CHECK (octet_length(notes) <= 4000),
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now() CHECK (updated_at >= created_at)
);
