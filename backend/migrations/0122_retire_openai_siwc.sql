-- Archive only retired accounts. Keep groups, client key bindings and historical costs.
lock table provider_accounts, account_group_accounts, account_schedules,
    provider_egress_account_overrides in share row exclusive mode;

create table retired_openai_siwc_accounts (
    account_id text primary key,
    account jsonb not null,
    memberships jsonb not null,
    schedule jsonb,
    egress_override jsonb
);

insert into retired_openai_siwc_accounts
select a.id, to_jsonb(a),
    coalesce((select jsonb_agg(to_jsonb(m) order by m.account_group_id)
              from account_group_accounts m where m.provider_account_id = a.id), '[]'::jsonb),
    to_jsonb(s), to_jsonb(e)
from provider_accounts a
left join account_schedules s on s.account_id = a.id
left join provider_egress_account_overrides e on e.provider_account_id = a.id
where a.provider_kind = 'openai' and a.authentication_kind = 'siwc';

delete from provider_accounts a using retired_openai_siwc_accounts r where a.id = r.account_id;
update runtime_settings set config_revision = config_revision + 1, updated_at = greatest(now(), updated_at)
where exists (select 1 from retired_openai_siwc_accounts);

-- Refuse legacy imports, including writes from an old instance during a rolling upgrade.
alter table provider_accounts
  add constraint provider_accounts_no_retired_siwc check (
    provider_kind <> 'openai' or authentication_kind <> 'siwc'
  ),
  drop constraint provider_accounts_credentials_ck,
  add constraint provider_accounts_credentials_ck check (
    jsonb_typeof(provider_credentials_json) = 'object'
    and octet_length(provider_credentials_json::text) <= 262144
      + case when provider_kind = 'antigravity' and authentication_kind = 'oauth'
             then octet_length('"schema_version": 2, ') else 0 end
      + case when provider_kind = 'openai' and authentication_kind = 'oauth'
                  and jsonb_typeof(provider_credentials_json -> 'scopes') = 'array'
             then 3 * least(131072, jsonb_array_length(provider_credentials_json -> 'scopes')) else 0 end
  );
