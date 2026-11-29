-- 授权回执与账号写入同事务提交；不保存 flow、回调地址或凭据文档。
create table provider_authorization_receipts (
    provider_kind text not null,
    flow_digest text not null check (flow_digest ~ '^[0-9a-f]{64}$'),
    owner_digest text not null check (owner_digest ~ '^[0-9a-f]{64}$'),
    config_revision bigint not null check (config_revision > 0),
    accounts_json jsonb not null check (
        jsonb_typeof(accounts_json) = 'array'
        and jsonb_array_length(accounts_json) between 1 and 200
        and octet_length(accounts_json::text) <= 65536
    ),
    created_at timestamptz not null default now(),
    expires_at timestamptz not null default (now() + interval '24 hours'),
    primary key (provider_kind, flow_digest),
    check (expires_at > created_at)
);

create index provider_authorization_receipts_expiry_idx on provider_authorization_receipts (expires_at);
