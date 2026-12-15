-- Admin maintenance history and private mailbox configuration only.
CREATE TABLE team_recovery_events (
    entry_id text NOT NULL REFERENCES account_relogin_entries(id) ON DELETE CASCADE,
    task_id text NOT NULL,
    event_key text NOT NULL,
    at timestamptz NOT NULL,
    detail jsonb NOT NULL,
    PRIMARY KEY (entry_id, task_id, event_key)
);
CREATE INDEX team_recovery_event_page ON team_recovery_events(entry_id, task_id, at DESC, event_key DESC);
INSERT INTO team_recovery_events
SELECT e.id, task->>'id', md5(event::text), (event->>'at')::timestamptz, event
FROM account_relogin_entries e
CROSS JOIN LATERAL jsonb_array_elements(coalesce(e.material#>'{maintenance,team,recovery,tasks}','[]')) task
CROSS JOIN LATERAL jsonb_array_elements(coalesce(task->'events','[]')) event
ON CONFLICT DO NOTHING;

CREATE TABLE team_mailboxes (
    mailbox text PRIMARY KEY,
    revision bigint NOT NULL DEFAULT 1,
    settings jsonb,
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE team_mail_jobs (
    id text PRIMARY KEY,
    state text NOT NULL,
    mailboxes jsonb NOT NULL,
    older boolean NOT NULL DEFAULT false,
    claim_generation bigint NOT NULL DEFAULT 0,
    results jsonb NOT NULL DEFAULT '{}',
    created_at timestamptz NOT NULL DEFAULT now(),
    updated_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX team_mail_one_job ON team_mail_jobs((true)) WHERE state IN ('queued','running','stopping');
