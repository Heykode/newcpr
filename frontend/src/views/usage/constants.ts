import type { UsageDisplayRecord } from './utils/records'
import type { OpsError } from '@/api'
import type { ConfigurableTableColumn } from '@/components/base/BaseTable/useTableColumns'
import { formatProvider } from './utils/format'

type OpsErrorRow = OpsError

export const usageRecordColumns: ConfigurableTableColumn<UsageDisplayRecord>[] = [
  {
    key: 'accountEmail',
    resizeMin: 96,
    hideable: false,
    label: '账号',
    kind: 'identity',
    size: '2xl',
  },
  {
    key: 'provider',
    label: '平台/类型',
    kind: 'status',
    size: 'sm',
    format: (value: unknown) => formatProvider(typeof value === 'string' ? value : null),
  },
  { key: 'model', resizeMin: 96, label: '模型', kind: 'custom', size: '2xl' },
  { key: 'outcome', label: '状态', kind: 'status', size: 'sm' },
  { key: 'reasoningEffort', resizeMin: 88, label: '推理强度', kind: 'status', align: 'left', size: 'lg' },
  { key: 'route', resizeMin: 96, label: '端点', kind: 'mono', width: 208 },
  { key: 'upstreamTransport', resizeMin: 88, label: '上游', kind: 'status', size: 'md' },
  { key: 'clientTransport', resizeMin: 88, label: '接入', kind: 'status', size: 'md' },
  { key: 'tokenDetails', resizeMin: 160, label: 'TOKEN', kind: 'numeric', size: 'xl' },
  { key: 'billing', resizeMin: 144, label: '费用', kind: 'numeric', size: 'lg' },
  { key: 'clientApiKeyName', label: 'Key 名称', kind: 'identity', size: 'lg', emptyText: '—' },
  { key: 'latency', resizeMin: 144, label: '延迟', kind: 'numeric', size: 'xl' },
  { key: 'performance', resizeMin: 120, label: '性能', kind: 'numeric', size: 'lg' },
  { key: 'createdAtDisplay', resizeMin: 96, label: '时间', kind: 'datetime', width: 128 },
  { key: 'clientIp', resizeMin: 96, label: 'IP', kind: 'custom', size: '3xl' },
  { key: 'userAgent', resizeMin: 144, label: 'User-Agent', kind: 'custom', size: '4xl' },
  { key: 'actions', resizeMin: 64, resizable: true, label: '操作', kind: 'actions', actionCount: 1, hideable: false },
]

export const opsErrorColumns: ConfigurableTableColumn<OpsErrorRow>[] = [
  { key: 'clientApiKeyName', label: 'Key 名称', kind: 'identity', size: 'lg', emptyText: '—' },
  { key: 'accountId', label: '账号', kind: 'identity', size: '3xl', emptyText: '未知账号', hideable: false },
  { key: 'accountPlanType', label: '套餐', kind: 'status', size: 'sm' },
  { key: 'provider', label: '平台/类型', kind: 'custom', size: 'sm' },
  { key: 'message', label: '错误', kind: 'custom', size: '4xl', hideable: false },
  { key: 'upstreamSendState', label: '发送状态', kind: 'custom', size: 'xl' },
  { key: 'model', label: '模型', kind: 'custom', size: 'xl', emptyText: '未记录模型' },
  { key: 'route', label: '端点', kind: 'mono', size: 'xl', emptyText: '未记录' },
  { key: 'createdAtDisplay', label: '时间', kind: 'datetime' },
  { key: 'requestId', label: '请求 ID', kind: 'mono', size: '2xl', emptyText: '未记录' },
  { key: 'clientIp', label: 'IP', kind: 'custom', size: '3xl', emptyText: '未记录' },
  { key: 'userAgent', label: 'User-Agent', kind: 'custom', size: '4xl', emptyText: '未记录' },
  { key: 'actions', label: '操作', kind: 'actions', actionCount: 1, hideable: false },
]

export const usageTimeRangeOptions = [
  { label: '今天', value: 'today' },
  { label: '最近 7 天', value: '7d' },
  { label: '最近 30 天', value: '30d' },
]
