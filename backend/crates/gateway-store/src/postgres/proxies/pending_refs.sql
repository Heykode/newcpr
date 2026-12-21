select ref, r.id as profile_id, slot
from account_relogin_entries r
cross join lateral unnest(r.proxy_ref_slots) with ordinality refs(ref, slot)
where r.proxy_ref_slots && $1::text[] and ref=any($1::text[]) and not exists(
    select 1 from provider_accounts a where a.provider_kind='openai'
      and a.authentication_kind='oauth' and lower(a.email)=lower(r.email))
