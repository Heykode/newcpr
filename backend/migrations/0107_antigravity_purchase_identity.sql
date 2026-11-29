-- Keep Codex user/workspace keys and all existing purchase amounts unchanged.
lock table provider_accounts in share row exclusive mode;
alter table account_purchase_identities
    drop constraint account_purchase_identities_upstream_account_id_check,
    add constraint account_purchase_identities_upstream_account_id_check
        check (upstream_account_id <> '' or provider_kind = 'antigravity');

create or replace function bind_account_purchase_identity() returns trigger language plpgsql as $$
declare
    resolved_id bigint;
    previous_id bigint;
    purchase_workspace text;
begin
    select identity_id into previous_id from account_purchase_bindings where provider_account_ref = NEW.id;
    -- Google subject is the verified principal; AGY has no workspace identity.
    purchase_workspace := case when NEW.provider_kind = 'antigravity' then ''
        else NEW.upstream_account_id end;
    if coalesce(NEW.upstream_user_id, '') = '' or (NEW.provider_kind <> 'antigravity' and coalesce(purchase_workspace, '') = '') then
        delete from account_purchase_bindings where provider_account_ref = NEW.id;
        return null;
    end if;
    insert into account_purchase_identities (provider_kind, upstream_user_id, upstream_account_id)
    values (NEW.provider_kind, NEW.upstream_user_id, purchase_workspace)
    on conflict (provider_kind, upstream_user_id, upstream_account_id) do nothing;
    select id into resolved_id from account_purchase_identities
    where provider_kind = NEW.provider_kind and upstream_user_id = NEW.upstream_user_id
      and upstream_account_id = purchase_workspace;
    -- Costs incurred before a principal was known cannot be silently presented as complete.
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

-- Bind existing Google accounts without rewriting credentials or attributing old requests.
insert into account_purchase_identities (provider_kind, upstream_user_id, upstream_account_id)
select distinct provider_kind, upstream_user_id, '' from provider_accounts
where provider_kind = 'antigravity' and coalesce(upstream_user_id, '') <> ''
on conflict (provider_kind, upstream_user_id, upstream_account_id) do nothing;

update account_purchase_identities p set history_complete_from = now()
where p.provider_kind = 'antigravity' and p.upstream_account_id = ''
  and exists (
    select 1 from provider_accounts a join account_cumulative_costs c
      on c.provider_account_ref = a.id and c.currency = 'USD' and c.amount > 0
    where a.provider_kind = p.provider_kind and a.upstream_user_id = p.upstream_user_id
      and not exists (select 1 from account_purchase_bindings b
        where b.provider_account_ref = a.id and b.identity_id = p.id)
  );

insert into account_purchase_bindings (provider_account_ref, identity_id)
select a.id, p.id from provider_accounts a join account_purchase_identities p
  on p.provider_kind = a.provider_kind and p.upstream_user_id = a.upstream_user_id
  and p.upstream_account_id = ''
where a.provider_kind = 'antigravity' and coalesce(a.upstream_user_id, '') <> ''
on conflict (provider_account_ref) do update set identity_id = excluded.identity_id;
