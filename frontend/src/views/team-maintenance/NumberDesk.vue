<script setup lang="ts">
import type { ReloginEntry } from '@/api/modules/relogin'
import type { NumberChange, NumberRecord, NumberState } from '@/api/modules/team-desk'
import { History, Pencil, RefreshCw, Trash2 } from '@lucide/vue'
import { computed, ref, shallowRef, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'
import { toast } from '@/components/base/BaseToast'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import DeskPages from './DeskPages.vue'
import { useDeskPage } from './useDeskPage'

const props = defineProps<{ entries: ReloginEntry[] }>()
const emit = defineEmits<{ refreshEntries: [] }>()
const labels: Record<NumberState, string> = { pending: '待验证', verified: '人工确认通过', failed: '验证失败', disabled: '已停用' }
const records = shallowRef<NumberRecord[]>([])
const busy = ref(false)
const failure = ref('')
const search = ref('')
const filter = ref('')
const page = ref(1)
const phone = ref('')
const entry = ref('')
const state = ref<NumberState>('pending')
const editing = shallowRef<NumberRecord>()
const editOpen = ref(false)
const deleting = ref(false)
const historyId = ref('')
const email = computed(() => new Map(props.entries.map(e => [e.id, e.email])))
const options = computed(() => [{ value: '', label: '未绑定' }, ...props.entries.map(e => ({ value: e.id, label: e.email }))])
const states = Object.entries(labels).map(([value, label]) => ({ value, label }))
const filtered = computed(() => records.value.filter(r => (!filter.value || filter.value === r.state)
  && `${r.number} ${email.value.get(r.entryId ?? '') ?? ''}`.toLowerCase().includes(search.value.trim().toLowerCase())))
const changed = computed(() => (editing.value?.entryId ?? '') !== entry.value)
const valid = computed(() => (!entry.value || email.value.has(entry.value)) && (editing.value
  ? changed.value || (state.value !== editing.value.state && (state.value !== 'verified' || !!entry.value))
  : /^\+[1-9]\d{6,14}$/.test(phone.value.trim())))
const history = useDeskPage(() => historyId.value, (offset, signal) => historyId.value ? teamDesk('number_history', { id: historyId.value, offset }, signal) : Promise.resolve([]))
watch([search, filter], () => {
  page.value = 1
})
watch(editOpen, (value) => {
  if (!value)
    phone.value = ''
})
async function refresh() {
  busy.value = true
  try {
    records.value = await teamDesk('numbers', {})
    failure.value = ''
    page.value = Math.min(page.value, Math.max(1, Math.ceil(filtered.value.length / 25)))
  }
  catch (e) {
    failure.value = errorMessage(e)
  }
  finally {
    busy.value = false
  }
}
function edit(row?: NumberRecord) {
  editing.value = row
  phone.value = ''
  entry.value = row?.entryId ?? ''
  state.value = row?.state ?? 'pending'
  editOpen.value = true
}
async function save(remove = false) {
  if (busy.value || (!remove && !valid.value))
    return
  busy.value = true
  try {
    const row = editing.value
    if (row) {
      let operation: NumberChange = { type: state.value }
      if (remove)
        operation = { type: 'delete' }
      else if (changed.value)
        operation = entry.value ? { type: 'bind', entry: entry.value } : { type: 'unbind' }
      await teamDesk('update_number', { id: row.id, revision: row.revision, operation })
    }
    else if (!remove) {
      await teamDesk('register_number', { number: phone.value.trim(), entryId: entry.value || undefined })
    }
    editOpen.value = false
    deleting.value = false
    historyId.value = ''
    toast.success(remove ? '号码已删除' : '号码记录已保存')
  }
  catch (e) {
    toast.error(errorMessage(e))
  }
  finally {
    await refresh()
  }
}
void refresh()
</script>

<template>
  <section class="min-w-0 space-y-3 text-cp-sm">
    <div class="grid grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-2 sm:flex sm:flex-wrap">
      <BaseInput v-model="search" class="col-span-3 min-w-40 flex-1" placeholder="搜索邮箱或号码尾号" aria-label="搜索自有号码" clearable />
      <BaseSelect v-model="filter" class="min-w-0 sm:w-40" :options="[{ value: '', label: '全部状态' }, ...states]" aria-label="验证状态筛选" />
      <BaseIconButton label="刷新记录" title="刷新记录" :loading="busy" @click="emit('refreshEntries'); refresh()">
        <RefreshCw class="size-4" />
      </BaseIconButton>
      <BaseButton :disabled="busy" @click="edit()">
        添加自有号码
      </BaseButton>
    </div>
    <p v-if="failure" role="alert" class="text-cp-error">
      {{ failure }}
    </p>
    <p v-else-if="!filtered.length && !busy" class="py-4 text-cp-text-secondary">
      暂无匹配的自有号码
    </p>
    <article v-for="r in filtered.slice((page - 1) * 25, page * 25)" :key="r.id" class="space-y-2 border-b border-cp-border-secondary py-2">
      <div class="flex min-w-0 flex-wrap items-center gap-3">
        <strong class="tabular-nums">{{ r.number }}</strong>
        <span class="min-w-0 flex-1 basis-40 break-all">{{ email.get(r.entryId ?? '') ?? '未绑定' }}</span>
        <span :class="r.state === 'verified' ? 'text-cp-success' : 'text-cp-text-secondary'">{{ labels[r.state] }}</span>
        <time class="text-cp-xs text-cp-text-secondary">{{ formatDateTime(r.updatedAt) }}</time>
        <div class="flex items-center gap-1">
          <BaseIconButton label="编辑绑定与状态" title="编辑绑定与状态" :disabled="busy" @click="edit(r)">
            <Pencil class="size-4" />
          </BaseIconButton>
          <BaseIconButton label="变更记录" title="变更记录" :aria-expanded="historyId === r.id" @click="historyId = historyId === r.id ? '' : r.id">
            <History class="size-4" />
          </BaseIconButton>
          <BaseIconButton label="删除号码" title="删除号码" :disabled="busy" @click="editing = r; deleting = true">
            <Trash2 class="size-4" />
          </BaseIconButton>
        </div>
      </div>
      <div v-if="historyId === r.id" class="space-y-2 text-cp-xs text-cp-text-secondary">
        <p v-if="history.error.value" class="text-cp-error">
          {{ history.error.value }}
        </p>
        <p v-for="(h, i) in history.rows.value" :key="i" class="break-all">
          {{ formatDateTime(h.at) }} · {{ email.get(h.entryId ?? '') ?? '未绑定或资料已删除' }} · {{ labels[h.state] }}
        </p>
        <DeskPages :page="history.page.value" :more="history.more.value" :loading="history.loading.value" @change="history.load" />
      </div>
    </article>
    <BaseTablePagination v-if="filtered.length > 25" :pagination="{ currentPage: page, pageSize: 25, pageSizes: [25], total: filtered.length }" :loading="busy" @page-change="page = $event" />
    <BaseModal v-model="editOpen" :title="editing ? `编辑 ${editing.number}` : '添加自有号码'" :dismissible="!busy">
      <div class="space-y-3">
        <BaseInput v-if="!editing" v-model="phone" inputmode="tel" aria-label="国际电话号码" placeholder="国际号码，含 + 和国家代码" autocomplete="off" :disabled="busy" />
        <BaseSelect v-model="entry" :options="options" aria-label="绑定账号" :disabled="busy" />
        <BaseSelect v-if="editing && !changed" v-model="state" aria-label="人工验证状态" :disabled="busy" :options="states.map(s => ({ ...s, disabled: s.value === 'verified' && !entry }))" />
        <p v-else-if="editing" class="text-cp-sm text-cp-warning">
          绑定变更后，状态重置为待验证。
        </p>
      </div>
      <template #footer>
        <BaseButton :loading="busy" :disabled="!valid" @click="save()">
          保存号码
        </BaseButton>
      </template>
    </BaseModal>
    <BaseConfirmModal v-model="deleting" title="删除号码及变更记录" destructive :loading="busy" @confirm="save(true)">
      {{ editing?.number }} · 绑定账号资料保留。
    </BaseConfirmModal>
  </section>
</template>
