-- 队列仍使用精确版本确认；事实投影无需重复保存该版本。
alter table request_analytics_facts drop column source_version;
