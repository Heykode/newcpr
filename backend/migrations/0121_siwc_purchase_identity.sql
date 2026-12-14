-- Only the purchase ledger reserves the empty OpenAI workspace for SIWC subjects.
lock table provider_accounts in share row exclusive mode;
alter table account_purchase_identities
    drop constraint account_purchase_identities_upstream_account_id_check,
    add constraint account_purchase_identities_upstream_account_id_check
        check (upstream_account_id <> '' or provider_kind in ('antigravity', 'openai'));

create or replace function bind_account_purchase_identity() returns trigger language plpgsql as $$
declare
    resolved_id bigint;
    previous_id bigint;
    purchase_workspace text;
begin
    purchase_workspace := case
        when NEW.provider_kind = 'antigravity'
          or (NEW.provider_kind = 'openai' and NEW.authentication_kind = 'siwc') then ''
        else nullif(NEW.upstream_account_id, '')
    end;
    if nullif(NEW.upstream_user_id, '') is null or purchase_workspace is null then
        delete from account_purchase_bindings where provider_account_ref = NEW.id;
        return null;
    end if;
    select identity_id into previous_id from account_purchase_bindings where provider_account_ref = NEW.id;
    insert into account_purchase_identities (provider_kind, upstream_user_id, upstream_account_id)
    values (NEW.provider_kind, NEW.upstream_user_id, purchase_workspace)
    on conflict (provider_kind, upstream_user_id, upstream_account_id) do nothing;
    select id into resolved_id from account_purchase_identities
    where provider_kind = NEW.provider_kind and upstream_user_id = NEW.upstream_user_id
      and upstream_account_id = purchase_workspace;
    if previous_id is null and exists (select 1 from account_cumulative_costs
        where provider_account_ref = NEW.id and currency = 'USD' and amount > 0) then
        update account_purchase_identities set history_complete_from = now() where id = resolved_id;
    end if;
    insert into account_purchase_bindings (provider_account_ref, identity_id)
    values (NEW.id, resolved_id)
    on conflict (provider_account_ref) do update set identity_id = excluded.identity_id;
    return null;
end
$$;

-- Import upserts may change only the authentication kind, not the principal columns.
drop trigger provider_accounts_purchase_identity_update on provider_accounts;
create trigger provider_accounts_purchase_identity_update
after update of provider_kind, authentication_kind, upstream_user_id, upstream_account_id on provider_accounts
for each row when ((OLD.provider_kind, OLD.authentication_kind, OLD.upstream_user_id, OLD.upstream_account_id)
    is distinct from (NEW.provider_kind, NEW.authentication_kind, NEW.upstream_user_id, NEW.upstream_account_id))
execute function bind_account_purchase_identity();

-- Bind existing subjects without attributing pre-migration requests to a guessed identity.
insert into account_purchase_identities (provider_kind, upstream_user_id, upstream_account_id, history_complete_from)
select 'openai', a.upstream_user_id, '', case when bool_or(c.amount > 0) then now() end
from provider_accounts a
left join account_cumulative_costs c on c.provider_account_ref = a.id and c.currency = 'USD'
where a.provider_kind = 'openai' and a.authentication_kind = 'siwc' and nullif(a.upstream_user_id, '') is not null
group by a.upstream_user_id
on conflict (provider_kind, upstream_user_id, upstream_account_id) do nothing;

insert into account_purchase_bindings (provider_account_ref, identity_id)
select a.id, p.id from provider_accounts a join account_purchase_identities p
  on p.provider_kind = a.provider_kind and p.upstream_user_id = a.upstream_user_id
  and p.upstream_account_id = ''
where a.provider_kind = 'openai' and a.authentication_kind = 'siwc'
on conflict (provider_account_ref) do update set identity_id = excluded.identity_id;
