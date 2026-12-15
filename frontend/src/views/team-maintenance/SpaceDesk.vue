<script setup lang="ts">
import type { ReloginEntry } from '@/api/modules/relogin'
import type { TeamAction, TeamBatch, TeamMember } from '@/api/modules/team-maintenance'
import { computed, ref, watch } from 'vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import { formatDateTime } from '@/utils/date'
import { maintenanceBusy } from '../relogin/maintenance'
import { reloginDisplayName } from '../relogin/presentation'
import { actionLabels, statusLabels, toggleSelection } from './presentation'

const props = defineProps<{ entries: ReloginEntry[], batch?: TeamBatch | null, members: Set<string> | null, directory: TeamMember[], blocked: boolean, workspace: string, motherId: string }>()
const emit = defineEmits<{ start: [action: TeamAction, ids: Set<string>, fromDirectory: boolean], history: [id: string] }>()
const mode = ref('desk')
const search = ref('')
const page = ref(1)
const selected = ref(new Set<string>())
const modes = [{ value: 'desk', label: '任务台' }, { value: 'join', label: '进入空间' }, { value: 'merge', label: '合并空间' }, { value: 'leave', label: '移出空间' }]
const otherTasks = computed(() => props.entries.filter(e => e.team?.mother && e.team.batch && (e.id !== props.motherId || e.team.batch.workspaceId !== props.workspace)
  && `${e.email} ${reloginDisplayName(e)} ${e.team.batch.workspaceId}`.toLowerCase().includes(search.value.trim().toLowerCase())))
const current = computed(() => props.batch?.workspaceId === props.workspace ? props.batch : null)
const filtered = computed(() => {
  const byEmail = new Map(props.entries.map(e => [e.email.toLowerCase(), e]))
  const rows = mode.value === 'leave'
    ? props.directory.map((m) => {
        const local = byEmail.get(m.email.toLowerCase())
        return { id: m.id, email: m.email, name: local ? reloginDisplayName(local) : m.name || m.email, local, active: m.active }
      })
    : props.entries.filter(e => !e.team?.mother).map(e => ({ id: e.id, email: e.email, name: reloginDisplayName(e), local: e, active: props.members?.has(e.email.toLowerCase()) }))
  return rows.filter(row => `${row.email} ${row.name}`.toLowerCase().includes(search.value.trim().toLowerCase()))
})
const visible = computed(() => filtered.value.slice((page.value - 1) * 25, page.value * 25))
const selectable = computed(() => visible.value.filter(row => !row.local || !maintenanceBusy(row.local)).map(e => e.id))
const selectedRows = computed(() => filtered.value.filter(row => selected.value.has(row.id)))
const disabled = computed(() => props.blocked || !selected.value.size || selected.value.size > 500 || selectedRows.value.length !== selected.value.size || selectedRows.value.some(row => row.local && maintenanceBusy(row.local)))
const canSeparate = computed(() => selectedRows.value.every(row => row.active && row.local && !row.local.team?.mother))
watch([mode, search], () => {
  page.value = 1
  selected.value = new Set()
})
watch(filtered, (rows, previous) => {
  const old = new Map(previous.map(row => [row.id, row.email]))
  selected.value = new Set(rows.filter(row => selected.value.has(row.id) && old.get(row.id) === row.email).map(row => row.id))
  page.value = Math.min(page.value, Math.max(1, Math.ceil(rows.length / 25)))
})
function start(action: TeamAction) {
  if (disabled.value)
    return
  if (action === 'leave') {
    if (canSeparate.value)
      emit('start', action, new Set(selectedRows.value.map(row => row.local!.id)), false)
    return
  }
  emit('start', action, new Set(selected.value), action === 'kick')
}
</script>

<template>
  <section class="min-w-0 space-y-3 text-cp-sm">
    <div class="flex min-w-0 flex-wrap items-center gap-2">
      <BaseSegmented v-model="mode" label="空间操作" size="sm" :options="modes" />
      <BaseInput v-model="search" class="min-w-40 flex-1" aria-label="搜索空间账号" placeholder="搜索名称或邮箱" clearable />
    </div>
    <div v-if="mode === 'desk' && current" class="space-y-2 border-b border-cp-border-secondary pb-3">
      <div class="flex flex-wrap items-center gap-2">
        <strong>{{ actionLabels[current.action] }} · {{ statusLabels[current.status] }}</strong>
        <span class="mr-auto">已完成 {{ current.items.filter(i => i.status === 'succeeded').length }}/{{ current.items.length }}</span>
        <slot name="controls" />
        <BaseButton size="sm" variant="link" @click="emit('history', motherId)">
          查看任务
        </BaseButton>
      </div>
      <div class="max-h-52 overflow-y-auto">
        <div v-for="item in current.items" :key="item.email" class="flex flex-wrap justify-between gap-1 py-1 [overflow-wrap:anywhere]">
          <span>{{ item.email }}</span>
          <span>{{ statusLabels[item.status] }} · {{ item.message }}</span>
        </div>
      </div>
    </div>
    <details v-if="mode === 'desk' && otherTasks.length">
      <summary class="cursor-pointer">
        其他工作区任务（{{ otherTasks.length }}）
      </summary>
      <div v-for="row in otherTasks" :key="row.id" class="flex min-w-0 flex-wrap items-center gap-3 py-3">
        <template v-if="row.team?.batch">
          <div class="min-w-0 flex-1 basis-48 [overflow-wrap:anywhere]">
            <strong>{{ reloginDisplayName(row) }}</strong>
            <div class="text-cp-xs text-cp-text-secondary">
              {{ row.team.batch.workspaceId }} · {{ formatDateTime(row.team.batch.createdAt) }}
            </div>
          </div>
          <span>{{ actionLabels[row.team.batch.action] }} · {{ statusLabels[row.team.batch.status] }}</span>
          <BaseButton size="sm" variant="secondary" @click="emit('history', row.id)">
            查看任务
          </BaseButton>
        </template>
      </div>
    </details>
    <div class="flex flex-wrap items-center gap-2">
      <BaseCheckbox label="本页账号" show-label :model-value="!!selectable.length && selectable.every(id => selected.has(id))" :disabled="!selectable.length" @update:model-value="v => selected = toggleSelection(selected, selectable, v)" />
      <span class="mr-auto">已选 {{ selected.size }} / {{ filtered.length }}</span>
      <template v-if="mode === 'join'">
        <BaseButton variant="secondary" :disabled="disabled" @click="start('request_join')">
          申请并批准
        </BaseButton>
        <BaseButton :disabled="disabled" @click="start('invite')">
          邀请并入队
        </BaseButton>
      </template>
      <template v-else-if="mode === 'merge' || mode === 'desk'">
        <BaseButton v-if="mode === 'merge'" variant="secondary" :disabled="disabled || !canSeparate" @click="start('merge_personal')">
          仅合并个人空间
        </BaseButton>
        <BaseButton :disabled="disabled" @click="start('workspace_merge')">
          空间合并任务
        </BaseButton>
      </template>
      <template v-else>
        <BaseButton variant="secondary" :disabled="disabled || !canSeparate" @click="start('leave')">
          子号退出
        </BaseButton>
        <BaseButton variant="destructive" :disabled="disabled" @click="start('kick')">
          母号移出
        </BaseButton>
      </template>
    </div>
    <p v-if="!members" class="text-cp-warning">
      当前工作区成员列表暂不可用
    </p>
    <div class="divide-y divide-cp-border-secondary">
      <div v-for="row in visible" :key="row.id" class="flex min-w-0 items-center gap-3 py-3">
        <BaseCheckbox :label="`空间账号 ${row.email}`" :model-value="selected.has(row.id)" :disabled="!!row.local && maintenanceBusy(row.local)" @update:model-value="v => selected = toggleSelection(selected, [row.id], v)" />
        <div class="min-w-0 flex-1 break-all">
          <strong>{{ row.name }}</strong>
          <div v-if="row.email !== row.name" class="text-cp-xs text-cp-text-secondary">
            {{ row.email }}
          </div>
        </div>
        <span class="shrink-0" :class="row.active ? 'text-cp-success' : 'text-cp-text-secondary'">{{ !row.local ? '无本地资料' : maintenanceBusy(row.local) ? '维护中' : !members ? '待核实' : row.active ? '已加入' : mode === 'leave' ? '已停用' : '未加入或已停用' }}</span>
      </div>
      <p v-if="!filtered.length" class="py-4 text-cp-text-secondary">
        暂无匹配的账号资料
      </p>
    </div>
    <BaseTablePagination v-if="filtered.length > 25" :pagination="{ currentPage: page, pageSize: 25, pageSizes: [25], total: filtered.length }" :loading="false" @page-change="page = $event" />
  </section>
</template>
