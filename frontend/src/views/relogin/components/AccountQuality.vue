<script setup lang="ts">
import type { QualityMonitoring } from '@/api/modules/quality-ops'
import type { ReloginEntry } from '@/api/modules/relogin'
import { computed } from 'vue'
import { monitoringPresentation } from '@/components/quality-ops/monitoring'
import { qualityStatusColor, qualityVerdictLabel } from '@/components/quality-ops/presentation'
import { formatDateTime } from '@/utils/date'
import { shortWorkspace } from '../presentation'

const props = defineProps<{ row: ReloginEntry, quality: Record<string, QualityMonitoring>, loading: boolean, failed: boolean }>()
const results = computed(() => props.row.poolAccountIds.flatMap((id) => {
  const result = props.quality[id]
  const workspace = props.row.poolAccounts?.find(account => account.id === id)?.workspaceId
  if (!result)
    return []
  const overdue = result.enabled && !result.running && !result.pending && Date.parse(result.nextRunAt) < Date.now()
  const stale = props.failed || overdue
  const state = monitoringPresentation(result)
  return [{ id, workspace: shortWorkspace(workspace ?? null), result, state, stale }]
}))
</script>

<template>
  <div class="min-w-0 break-all text-cp-xs text-cp-text-secondary">
    <div v-if="row.poolAccountIds.length">
      <span :title="`已入池 ${row.poolAccountIds.length} 个工作区`">{{ row.poolAccountIds.length }} 个工作区</span>
      <div v-if="row.poolAccounts?.length">
        {{ row.poolAccounts.map(a => shortWorkspace(a.workspaceId)).join('、') }}
      </div>
    </div>
    <div v-for="item in results" :key="item.id">
      <span v-if="row.poolAccountIds.length > 1">{{ item.workspace }} · </span>
      <span v-if="!item.result.enabled || item.result.running || item.result.pending" :class="item.state.tone">{{ item.state.label }} · </span>
      <span v-if="item.stale" class="text-cp-warning-text">{{ failed ? '刷新失败' : '检测逾期' }} · </span>
      <span :class="!item.result.enabled || item.stale ? 'text-cp-text-tertiary' : qualityStatusColor(item.result.lastStatus)">
        {{ !item.result.enabled || item.stale ? '上次：' : '' }}{{ qualityVerdictLabel(item.result.lastStatus, item.result.detectionMode) }}
      </span>
      <div v-if="item.result.lastRunAt" class="text-cp-text-tertiary tabular-nums" :title="formatDateTime(item.result.lastRunAt)">
        上次检测 {{ formatDateTime(item.result.lastRunAt).slice(5, 16) }}
      </div>
    </div>
    <span v-if="!row.poolAccountIds.length" class="text-cp-text-tertiary" aria-label="未入池">-</span>
    <span v-else-if="!results.length">{{ failed ? '状态暂不可用' : loading ? '读取中' : '未配置质量检测' }}</span>
  </div>
</template>
