-- Slot positions are part of the deletion snapshot. Keep nulls and repeated IDs.
alter table account_relogin_entries add column proxy_ref_slots text[]
generated always as (array[
    material#>>'{maintenance,import_egress,proxy_id}',
    material#>>'{maintenance,import_egress,credential_proxy_id}',
    material#>>'{maintenance,team,proxy_id}',
    material#>>'{enrollment,config,outboundProxyId}',
    material#>>'{enrollment,config,credentialProxyId}',
    case when material#>>'{enrollment_plan,state}' not in ('done','completed_early')
        then material#>>'{enrollment_plan,enrollment,config,outboundProxyId}' end,
    case when material#>>'{enrollment_plan,state}' not in ('done','completed_early')
        then material#>>'{enrollment_plan,enrollment,config,credentialProxyId}' end
]) stored;

create index account_relogin_proxy_refs_idx on account_relogin_entries using gin (proxy_ref_slots);

-- Lock only changed references, including removals. A proxy deletion takes FOR UPDATE
-- before rereading its snapshot. Missing proxies remain valid historical references.
create function fence_profile_proxy_refs() returns trigger language plpgsql as $$
declare
    touched text[];
begin
    if tg_op = 'INSERT' then
        touched := new.proxy_ref_slots;
    elsif tg_op = 'DELETE' then
        touched := old.proxy_ref_slots;
    elsif old.id <> new.id or old.email <> new.email then
        touched := old.proxy_ref_slots || new.proxy_ref_slots;
    elsif old.proxy_ref_slots = new.proxy_ref_slots then
        return null;
    else
        select array_agg(v.ref) into touched
        from unnest(old.proxy_ref_slots, new.proxy_ref_slots) as pair(prev, curr)
        cross join lateral (values (prev), (curr)) v(ref)
        where prev is distinct from curr;
    end if;

    if cardinality(array_remove(touched, null)) > 0 then
        perform id from outbound_proxies where id = any(touched) order by id for key share;
    end if;
    return null;
end
$$;

create trigger account_relogin_proxy_refs_fence
after insert or update or delete on account_relogin_entries
for each row execute function fence_profile_proxy_refs();
