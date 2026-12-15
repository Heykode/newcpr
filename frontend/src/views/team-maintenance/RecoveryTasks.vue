<script setup lang="ts">
import type { ReloginEntry } from '@/api/modules/relogin'
import type { RecoveryControl, RecoveryRow, RecoveryTask } from '@/api/modules/team-desk'
import { useIntervalFn } from '@vueuse/core'
import { computed, ref, shallowRef, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseMenuItem from '@/components/base/BaseMenuItem.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { toast } from '@/components/base/BaseToast'
import RowActionMenu from '@/components/RowActionMenu.vue'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import DeskPages from './DeskPages.vue'
import { toggleSelection } from './presentation'
import { useDeskPage } from './useDeskPage'

const props = defineProps<{ mother?: ReloginEntry, workspace: string, refreshKey?: RecoveryTask[] }>()
const emit = defineEmits<{ refresh: [] }>()
const scope = ref('all')
const active = ref(true)
const selected = ref(new Set<string>())
const busy = ref(false)
const operation = ref<RecoveryControl>('pause')
const confirmation = shallowRef<{ rows: RecoveryRow[], operation: RecoveryControl }>()
const log = shallowRef<RecoveryRow>()
const labels = { queued: '排队中', running: '执行中', waiting: '等待中', paused: '已暂停', failed: '失败待核实', succeeded: '已恢复', cancelled: '已取消', manual_done: '手动离队结束' }
const steps: Record<string, string> = { prepare: '准备子号登录', prepare_exit: '准备子号退出', prepare_manual_exit: '准备手动退出', inspect: '核实临停', join: '拉回成员', confirm: '确认加入', verify_join: '核实入队', dwell: '停留', switch: '切换普通席位', remove: '移出成员', verify_release: '核实释放', cooldown: '操作间隔', manual_remove: '手动离队', manual_cooldown: '离队间隔', done: '已完成' }
const options = [{ value: 'pause', label: '暂停' }, { value: 'resume', label: '核实并继续' }, { value: 'retry', label: '重试' }, { value: 'cancel', label: '取消未开始任务' }, { value: 'mother_kick', label: '母号移出' }, { value: 'child_leave', label: '子号退出' }, { value: 'delete', label: '删除任务' }]
const finished = (t: RecoveryTask) => ['succeeded', 'cancelled', 'manual_done'].includes(t.status)
function canControl(t: RecoveryTask, op: RecoveryControl) {
  if (op === 'delete')
    return true
  if (finished(t))
    return false
  if (op === 'resume')
    return ['paused', 'failed'].includes(t.status)
  if (op === 'retry')
    return t.status === 'failed'
  if (op === 'cancel')
    return ['prepare', 'inspect'].includes(t.step) && t.status !== 'running'
  if (op === 'pause')
    return !['paused', 'failed'].includes(t.status)
  return true
}
const scopeKey = computed(() => `${scope.value}/${props.mother?.id}/${props.workspace}/${active.value}`)
const { rows, page, more, loading, error, load } = useDeskPage(() => scopeKey.value, (offset, signal) => teamDesk('recovery_tasks', {
  id: scope.value === 'all' ? undefined : props.mother?.id,
  workspaceId: scope.value === 'workspace' ? props.workspace || undefined : undefined,
  active: active.value,
  offset,
}, signal))
const events = useDeskPage(() => `${log.value?.motherId}/${log.value?.task.id}`, (offset, signal) => log.value ? teamDesk('recovery_events', { id: log.value.motherId, taskId: log.value.task.id, offset }, signal) : Promise.resolve([]))
watch(page, () => selected.value.clear())
watch(rows, (current) => {
  const visible = new Set(current.map(row => row.task.id))
  selected.value = new Set([...selected.value].filter(id => visible.has(id)))
})
watch(scopeKey, () => {
  selected.value.clear()
  confirmation.value = undefined
  log.value = undefined
})
watch(() => props.refreshKey, () => {
  if (!busy.value && !loading.value)
    void load()
})
useIntervalFn(() => {
  if (!document.hidden && !busy.value && !loading.value && !confirmation.value)
    void load()
}, 5000)
function confirm(targets: RecoveryRow[], op: RecoveryControl) {
  const eligible = targets.filter(r => canControl(r.task, op))
  if (eligible.length)
    confirmation.value = { rows: eligible, operation: op }
}
async function execute() {
  const action = confirmation.value
  if (!action || busy.value)
    return
  busy.value = true
  const failures: string[] = []
  try {
    const groups = new Map<string, RecoveryRow[]>()
    for (const row of action.rows)
      groups.set(row.motherId, [...(groups.get(row.motherId) ?? []), row])
    for (const [id, group] of groups) {
      try {
        await teamDesk('control_recoveries', { id, revision: group[0]!.revision, taskIds: group.map(r => r.task.id), operation: action.operation })
      }
      catch (e) {
        failures.push(`${group[0]!.motherEmail}: ${errorMessage(e)}`)
      }
    }
    confirmation.value = undefined
    selected.value.clear()
    await load()
    emit('refresh')
    if (failures.length)
      toast.error(failures.join('\n'))
  }
  finally { busy.value = false }
}
</script>

<template>
  <section class="min-w-0 space-y-3 border-t border-cp-border-secondary pt-4">
    <div class="flex flex-wrap items-center gap-2">
      <strong class="mr-auto">自动恢复任务</strong>
      <BaseSelect v-model="scope" aria-label="恢复任务范围" class="w-44" :disabled="busy" :options="[{ value: 'all', label: '全部母号与工作区' }, ...(mother ? [{ value: 'mother', label: '当前母号' }] : []), ...(workspace ? [{ value: 'workspace', label: '当前工作区' }] : [])]" />
      <BaseCheckbox v-model="active" label="仅未结束任务" show-label :disabled="busy" />
      <BaseButton size="sm" :loading="loading" :disabled="busy" @click="load()">
        刷新任务
      </BaseButton>
    </div>
    <p v-if="error" role="alert" class="text-cp-error">
      {{ error }}
    </p>
    <div v-if="rows.length" class="flex flex-wrap items-center gap-2">
      <BaseCheckbox label="全选任务" show-label :disabled="busy" :model-value="rows.every(r => selected.has(r.task.id))" @update:model-value="v => selected = toggleSelection(selected, rows.map(r => r.task.id), v)" />
      <BaseSelect v-model="operation" aria-label="恢复任务操作" class="w-40" :options="options" :disabled="busy" />
      <BaseButton :disabled="busy || !rows.some(r => selected.has(r.task.id) && canControl(r.task, operation))" @click="confirm(rows.filter(r => selected.has(r.task.id)), operation)">
        执行（{{ selected.size }}）
      </BaseButton>
    </div>
    <article v-for="row in rows" :key="row.task.id" class="min-w-0 space-y-2 border-b border-cp-border-secondary pb-3">
      <div class="flex flex-wrap items-center gap-2">
        <BaseCheckbox :label="row.task.email" show-label class="mr-auto min-w-0 break-all" :disabled="busy" :model-value="selected.has(row.task.id)" @update:model-value="v => selected = toggleSelection(selected, [row.task.id], v)" />
        <strong>{{ labels[row.task.status] }} · {{ steps[row.task.step] }}</strong>
        <RowActionMenu :label="`更多 ${row.task.email} 的恢复操作`" menu-class="w-48 p-1.5" :disabled="busy">
          <BaseMenuItem v-for="op in options.filter(o => canControl(row.task, o.value as RecoveryControl))" :key="op.value" :tone="op.value === 'delete' ? 'destructive' : 'neutral'" :disabled="busy" @click.stop="confirm([row], op.value as RecoveryControl)">
            {{ op.label }}
          </BaseMenuItem>
        </RowActionMenu>
      </div>
      <div v-if="scope === 'all'" class="break-all text-cp-xs text-cp-text-secondary">
        {{ row.motherEmail }} · {{ row.task.workspaceId }}
      </div>
      <p v-if="row.task.message" class="break-all">
        {{ row.task.message }}
      </p>
      <p v-if="row.task.step === 'dwell' && row.task.dueAt">
        停留至 {{ formatDateTime(row.task.dueAt) }}
      </p>
      <BaseButton size="sm" variant="link" @click="log = row">
        步骤记录
      </BaseButton>
    </article>
    <p v-if="!loading && !error && !rows.length" class="text-cp-text-secondary">
      暂无自动恢复任务
    </p>
    <DeskPages :page="page" :more="more" :loading="loading" @change="load" />
    <BaseConfirmModal :model-value="!!confirmation" :title="`${options.find(o => o.value === confirmation?.operation)?.label ?? '恢复操作'}（${confirmation?.rows.length ?? 0}）`" :loading="busy" @update:model-value="v => { if (!v) confirmation = undefined }" @confirm="execute">
      <p v-if="confirmation?.operation === 'delete'">
        删除只停止后续流程，不撤回已经发出的请求，也不自动移出成员。
      </p>
      <p v-else-if="['mother_kick', 'child_leave'].includes(confirmation?.operation ?? '')">
        跳过停留和切席位，保留写操作间隔，核实成员后离队；不会标记自动恢复成功。
      </p>
      <p v-else-if="confirmation?.operation === 'retry'">
        先核实实时状态，尚未完成的写操作可能再次发送。
      </p>
      <p v-else>
        确认对所选任务执行此操作。
      </p>
    </BaseConfirmModal>
    <BaseModal :model-value="!!log" title="步骤记录" size="lg" @update:model-value="v => { if (!v) log = undefined }">
      <div class="space-y-3">
        <p class="break-all">
          {{ log?.task.email }} · {{ log?.task.workspaceId }}
        </p>
        <p v-if="events.error.value" role="alert" class="text-cp-error">
          {{ events.error.value }}
        </p>
        <div v-for="(event, i) in events.rows.value" :key="i" class="break-all border-b border-cp-border-secondary py-2">
          {{ formatDateTime(event.at) }} · {{ event.message }}
        </div>
        <DeskPages :page="events.page.value" :more="events.more.value" :loading="events.loading.value" @change="events.load" />
      </div>
    </BaseModal>
  </section>
</template>
