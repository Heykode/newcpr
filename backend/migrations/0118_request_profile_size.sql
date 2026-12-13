-- jsonb::text adds one space after each structural colon and comma.
-- Count only container separators, never punctuation inside a key or value.
create function request_profile_fits_limit(profile jsonb) returns boolean
language sql immutable strict parallel safe as $$
    select case
        when octet_length(profile::text) <= 65536 then true
        when octet_length(profile::text) > 2 * 65536 then false
        else octet_length(profile::text) - (
            select sum(case jsonb_typeof(node)
                when 'object' then greatest(0, 2 * (select count(*) from jsonb_object_keys(node)) - 1)
                when 'array' then greatest(0, jsonb_array_length(node) - 1)
                else 0
            end)
            from jsonb_path_query(profile, 'strict $.**') as nodes(node)
        ) <= 65536
    end
$$;

alter table provider_outbound_user_agents
    drop constraint provider_outbound_user_agent_selection,
    add constraint provider_outbound_user_agent_selection check (
        (mode = 'default' and custom_user_agent is null and configuration_json is null)
        or (mode in ('custom', 'custom-auto-version') and configuration_json is null
            and custom_user_agent is not null
            and octet_length(custom_user_agent) between 1 and 512
            and btrim(custom_user_agent) <> '' and custom_user_agent !~ '[[:cntrl:]]')
        or (mode = 'configuration' and custom_user_agent is null
            and configuration_json is not null and jsonb_typeof(configuration_json) = 'object'
            and request_profile_fits_limit(configuration_json))
    );
