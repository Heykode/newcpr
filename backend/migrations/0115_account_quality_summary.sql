-- Retain the last conclusive quality result independently of expiring run history.
alter table provider_accounts add column quality_last_definitive_status text
    check (quality_last_definitive_status in ('correct', 'incorrect'));

update provider_accounts a
   set quality_last_definitive_status = coalesce(
       case when q.last_status in ('correct', 'incorrect') then q.last_status end,
       (select r.status from quality_runs r
         where r.rule_id = q.id and r.status in ('correct', 'incorrect')
         order by r.started_at desc, r.id desc limit 1))
  from quality_rules q
 where q.account_id = a.id
   and a.provider_kind = 'openai' and a.authentication_kind = 'oauth';
