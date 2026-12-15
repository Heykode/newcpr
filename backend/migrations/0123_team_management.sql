-- Admin-only records. No triggers or writes on provider accounts or request accounting.
CREATE TABLE team_task_archive (
    entry_id text NOT NULL REFERENCES account_relogin_entries(id) ON DELETE CASCADE,
    id text NOT NULL,
    detail jsonb NOT NULL,
    PRIMARY KEY (entry_id, id)
);
INSERT INTO team_task_archive (entry_id, id, detail)
SELECT e.id, batch->>'id', batch
FROM account_relogin_entries e
CROSS JOIN LATERAL jsonb_array_elements(CASE WHEN jsonb_typeof(e.material#>'{maintenance,team,history}')='array'
    THEN e.material#>'{maintenance,team,history}' ELSE '[]'::jsonb END) batch
WHERE batch->>'id' IS NOT NULL
ON CONFLICT DO NOTHING;

CREATE TABLE team_workspace_reports (
    entry_id text NOT NULL REFERENCES account_relogin_entries(id) ON DELETE CASCADE,
    workspace_id text NOT NULL,
    checked_at timestamptz NOT NULL,
    snapshot jsonb NOT NULL,
    PRIMARY KEY (entry_id, workspace_id)
);
CREATE TABLE team_member_visits (
    entry_id text NOT NULL REFERENCES account_relogin_entries(id) ON DELETE CASCADE,
    workspace_id text NOT NULL,
    member_id text NOT NULL,
    email text NOT NULL,
    joined_at timestamptz,
    observed_at timestamptz NOT NULL,
    left_at timestamptz,
    PRIMARY KEY (entry_id, workspace_id, member_id, observed_at)
);
CREATE UNIQUE INDEX team_member_present ON team_member_visits (entry_id, workspace_id, member_id) WHERE left_at IS NULL;
CREATE INDEX team_member_lookup ON team_member_visits (email, observed_at DESC);

CREATE TABLE team_contact_profiles (
    entry_id text PRIMARY KEY REFERENCES account_relogin_entries(id) ON DELETE CASCADE,
    group_name text NOT NULL DEFAULT '',
    revision bigint NOT NULL DEFAULT 1
);
CREATE TABLE team_number_records (
    id text PRIMARY KEY,
    number text NOT NULL UNIQUE,
    entry_id text REFERENCES account_relogin_entries(id) ON DELETE SET NULL,
    state text NOT NULL DEFAULT 'pending',
    revision bigint NOT NULL DEFAULT 1,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE team_number_history (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    number_id text NOT NULL REFERENCES team_number_records(id) ON DELETE CASCADE,
    entry_id text REFERENCES account_relogin_entries(id) ON DELETE SET NULL,
    state text NOT NULL,
    changed_at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX team_number_changes ON team_number_history(number_id,id DESC);
CREATE INDEX team_number_binding ON team_number_records(entry_id);
CREATE INDEX team_number_previous_binding ON team_number_history(entry_id);
-- A profile can also be removed by an account deletion outside the desk.
CREATE FUNCTION team_number_clear_binding() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.state := 'pending';
    NEW.revision := OLD.revision + 1;
    NEW.updated_at := now();
    INSERT INTO team_number_history(number_id, state) VALUES (OLD.id, 'pending');
    RETURN NEW;
END
$$;
CREATE TRIGGER team_number_profile_removed BEFORE UPDATE OF entry_id ON team_number_records
FOR EACH ROW WHEN (OLD.entry_id IS NOT NULL AND NEW.entry_id IS NULL AND NEW.revision = OLD.revision)
EXECUTE FUNCTION team_number_clear_binding();
CREATE TABLE team_seat_reviews (
    id text PRIMARY KEY,
    entry_id text NOT NULL REFERENCES account_relogin_entries(id) ON DELETE CASCADE,
    workspace_id text NOT NULL,
    member_id text NOT NULL,
    email text NOT NULL,
    seat_type text NOT NULL,
    initial_held int NOT NULL,
    state text NOT NULL,
    revision bigint NOT NULL DEFAULT 1,
    checked_at timestamptz NOT NULL,
    events jsonb NOT NULL DEFAULT '[]'
);
CREATE UNIQUE INDEX team_active_review ON team_seat_reviews(workspace_id, member_id)
WHERE state NOT IN ('confirmed','cancelled');
CREATE UNIQUE INDEX team_active_email_review ON team_seat_reviews(lower(email))
WHERE state NOT IN ('confirmed','cancelled');
CREATE INDEX team_review_list ON team_seat_reviews(entry_id,workspace_id,id DESC);

CREATE TABLE team_mail_sync (
    mailbox text PRIMARY KEY,
    checked_at timestamptz NOT NULL,
    state text NOT NULL,
    uid_validity bigint,
    newest_uid bigint,
    oldest_uid bigint,
    more boolean NOT NULL DEFAULT false
);
CREATE TABLE team_mail_messages (
    id text PRIMARY KEY,
    mailbox text NOT NULL,
    category text NOT NULL,
    sender text NOT NULL,
    subject text NOT NULL,
    body text NOT NULL,
    received_at timestamptz NOT NULL,
    read_at timestamptz,
    deleted boolean NOT NULL DEFAULT false
);
CREATE INDEX team_mail_recent ON team_mail_messages(mailbox, received_at DESC, id) WHERE NOT deleted;
