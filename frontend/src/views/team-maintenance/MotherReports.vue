<script setup lang="ts">
import type { WorkspaceReport } from '@/api/modules/team-desk'
import { computed, ref, shallowRef, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import { seatLabel } from './presentation'

const props = defineProps<{ id: string, workspaces: { value: string, label: string }[], checkedAt?: string }>()
const expanded = ref(false)
const reports = shallowRef(new Map<string, WorkspaceReport>())
const rows = computed(() => props.workspaces.map(w => ({ ...w, report: reports.value.get(w.value) })))
const loading = ref(false)
const error = ref('')
watch([expanded, () => props.id, () => props.checkedAt], async ([open], _, cleanup) => {
  loading.value = false
  reports.value = new Map()
  error.value = ''
  if (!open)
    return
  const controller = new AbortController()
  cleanup(() => controller.abort())
  loading.value = true
  try {
    const result = await teamDesk('reports', { id: props.id }, controller.signal)
    if (!controller.signal.aborted)
      reports.value = new Map(result.map(row => [row.workspaceId, row]))
  }
  catch (e) {
    if (!controller.signal.aborted)
      error.value = errorMessage(e)
  }
  finally {
    if (!controller.signal.aborted)
      loading.value = false
  }
})
</script>

<template>
  <BaseButton variant="link" size="sm" :aria-expanded="expanded" @click="expanded = !expanded">
    {{ expanded ? '收起工作区统计' : '各工作区统计' }}
  </BaseButton>
  <div v-if="expanded" class="space-y-2 text-cp-xs text-cp-text-secondary">
    <p v-if="error" role="alert" class="text-cp-error">
      {{ error }}
    </p>
    <p v-else-if="loading">
      正在读取
    </p>
    <template v-else>
      <div v-for="{ value, label, report } in rows" :key="value" class="border-t border-cp-border-secondary pt-2">
        <strong>{{ label }}</strong>
        <div v-if="report">
          <div>{{ formatDateTime(report.checkedAt) }} · {{ report.visits }} 人次</div>
          <div>到期 {{ report.expiresAt ? formatDateTime(report.expiresAt) : '未知' }} · 累计费用 {{ report.costUsd ? `$${report.costUsd}` : '未知' }}</div>
          <div v-for="seat in report.seats" :key="seat.seatType">
            {{ seatLabel(seat.seatType) }} · 已用 {{ seat.used ?? '未知' }} · 临停 {{ seat.held ?? '未知' }} · 可用 {{ seat.available ?? '未知' }}
          </div>
        </div>
        <p v-else>
          暂无统计
        </p>
      </div>
    </template>
  </div>
</template>
