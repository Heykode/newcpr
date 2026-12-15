<script setup lang="ts">
import type { WorkspaceReport } from '@/api/modules/team-desk'
import { ref, shallowRef, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import DeskPages from './DeskPages.vue'
import { useDeskPage } from './useDeskPage'

const props = defineProps<{ id: string, workspace: string, checkedAt?: string }>()
const search = ref('')
const filter = ref('')
const report = shallowRef<WorkspaceReport>()
const failure = ref('')
const { rows, more, page, load, error, loading } = useDeskPage(() => JSON.stringify([filter.value, props.checkedAt]), (offset, signal) =>
  teamDesk('visits', { id: props.id, workspaceId: props.workspace, search: filter.value, offset }, signal))
watch(() => props.checkedAt, async (_, __, cleanup) => {
  const controller = new AbortController()
  cleanup(() => controller.abort())
  try {
    const summaries = await teamDesk('reports', { id: props.id }, controller.signal)
    if (!controller.signal.aborted) {
      failure.value = ''
      report.value = summaries.find(r => r.workspaceId === props.workspace)
    }
  }
  catch (e) {
    if (!controller.signal.aborted)
      failure.value = errorMessage(e)
  }
}, { immediate: true })
</script>

<template>
  <section class="space-y-3 border-t border-cp-border-secondary pt-3 text-cp-sm">
    <div class="flex flex-wrap items-center gap-3">
      <strong>成员进出记录</strong>
      <span v-if="report" class="text-cp-text-secondary">{{ report.visits }} 人次 · 匹配账号累计费用 {{ report.costUsd ? `$${report.costUsd}` : '未知' }} · {{ formatDateTime(report.checkedAt) }}</span>
    </div>
    <div class="flex min-w-0 items-center gap-2">
      <BaseInput v-model="search" class="min-w-0 flex-1" placeholder="搜索历史成员邮箱" aria-label="历史成员邮箱" clearable @keydown.enter="filter = search.trim()" @update:model-value="v => { if (!v) filter = '' }" />
      <BaseButton variant="secondary" :loading="loading" @click="filter === search.trim() ? load(0) : filter = search.trim()">
        查询
      </BaseButton>
    </div>
    <p v-if="error || failure" class="text-cp-error" role="alert">
      {{ error || failure }}
    </p>
    <div v-for="r in rows" :key="`${r.email}/${r.observedAt}`" class="grid gap-1 border-b border-cp-border-secondary py-2 [overflow-wrap:anywhere] md:grid-cols-3">
      <span>{{ r.email }} · {{ r.teams }} 个工作区</span>
      <span>{{ r.joinedAt ? '加入' : '首次记录' }} {{ formatDateTime(r.joinedAt ?? r.observedAt) }}</span>
      <span>{{ r.leftAt ? `确认离开 ${formatDateTime(r.leftAt)}` : '未记录离开' }}</span>
    </div>
    <p v-if="!loading && !rows.length && !error" class="text-cp-text-secondary">
      暂无进出记录
    </p>
    <DeskPages :page="page" :more="more" :loading="loading" @change="load" />
  </section>
</template>
