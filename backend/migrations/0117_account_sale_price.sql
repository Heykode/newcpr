-- Administrative CNY price per USD of confirmed usage, independent of billing.
alter table account_purchase_identities
    add column sale_price_cny_per_usd numeric(20,10)
    check (sale_price_cny_per_usd >= 0 and sale_price_cny_per_usd <> 'NaN'::numeric);
