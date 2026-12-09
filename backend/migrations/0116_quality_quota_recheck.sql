-- Scheduling metadata only; quota access, credentials and account settings are unchanged.
alter table provider_accounts add column quality_quota_recovered_at timestamptz;
alter table quality_rules add column quota_probe_checked_at timestamptz;
