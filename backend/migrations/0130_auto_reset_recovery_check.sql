-- 临期库存检查可以提前唤醒，不能因此跳过或提前发起周额度复查。
alter table account_auto_reset_policies add column recovery_check_at timestamptz;

update account_auto_reset_policies
set recovery_check_at = awaiting_weekly_recovery_since + interval '10 seconds',
    next_check_at = least(next_check_at, awaiting_weekly_recovery_since + interval '10 seconds')
where awaiting_weekly_recovery_since is not null;
