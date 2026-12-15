<script setup lang="ts">
import type { Mailbox, MailState, MailSummary, MailSyncJob } from '@/api/modules/team-desk'
import { Pencil, Plus, RefreshCw, Trash2 } from '@lucide/vue'
import { useIntervalFn } from '@vueuse/core'
import { computed, onBeforeUnmount, ref, shallowRef, watch } from 'vue'
import { teamDesk } from '@/api/modules/team-desk'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { toast } from '@/components/base/BaseToast'
import { errorMessage } from '@/utils/async'
import { formatDateTime } from '@/utils/date'
import DeskPages from './DeskPages.vue'
import MailboxEditor from './MailboxEditor.vue'
import { toggleSelection } from './presentation'
import { useDeskPage } from './useDeskPage'

const boxes = shallowRef<Mailbox[]>([])
const mailbox = ref('')
const unread = ref(false)
const search = ref('')
const filter = ref('')
const category = ref('')
const mailboxError = ref('')
const syncError = ref('')
const results = ref<Record<string, string>>({})
const selected = ref(new Set<string>())
const busy = ref(false)
const syncing = defineModel<boolean>('syncing', { required: true })
const completed = ref(0)
const total = ref(0)
const stopping = ref(false)
const job = shallowRef<MailSyncJob | null>(null)
const editorOpen = ref(false)
const editing = shallowRef<Mailbox>()
const removing = shallowRef<Mailbox>()
const refreshing = ref(false)
const deleting = ref(false)
const mailOpen = ref(false)
const opened = shallowRef<MailSummary>()
const body = ref('')
const labels: Record<MailState, string> = { unchecked: '未连接', ok: '上次同步成功', denied: '授权失败', changed: '邮箱已变化，请重新同步', failed: '连接或读取失败' }
const categories: Record<string, string> = { invitation: '邀请', team: '团队', billing: '账单', security: '安全通知', other: '其他' }
const options = computed(() => [{ value: '', label: '全部邮箱' }, ...boxes.value.map(b => ({ value: b.mailbox, label: b.mailbox }))])
const targets = computed(() => boxes.value.filter(b => !mailbox.value || b.mailbox === mailbox.value))
const { rows, page, more, error, load, loading } = useDeskPage(() => JSON.stringify([mailbox.value, category.value, filter.value, unread.value]), (offset, signal) =>
  teamDesk('inbox', { mailbox: mailbox.value || undefined, category: category.value || undefined, unread: unread.value, search: filter.value, offset }, signal))
let alive = true
let boxRequest: AbortController | undefined
onBeforeUnmount(() => {
  alive = false
  boxRequest?.abort()
})
watch(rows, () => {
  selected.value = new Set()
})
watch(mailOpen, (value) => {
  if (!value) {
    body.value = ''
    opened.value = undefined
  }
})
let polling = false
let syncedResults = ''
async function pollSync() {
  if (polling || !alive)
    return
  polling = true
  try {
    const current = await teamDesk('mail_sync', {})
    if (!alive)
      return
    syncError.value = ''
    job.value = current
    syncing.value = !!current && ['queued', 'running', 'stopping'].includes(current.state)
    stopping.value = current?.state === 'stopping'
    total.value = current?.mailboxes.length ?? 0
    completed.value = Object.keys(current?.results ?? {}).length
    results.value = Object.fromEntries(Object.entries(current?.results ?? {}).map(([box, r]) => [box, r.state === 'ok' ? `新增 ${r.added} · 跳过 ${r.skipped}${r.pending ? ' · 仍有新邮件' : ''}` : labels[r.state]]))
    const resultKey = JSON.stringify([current?.id, current?.state, current?.results])
    if (current && resultKey !== syncedResults && (completed.value > 0 || !syncing.value)) {
      syncedResults = resultKey
      await Promise.all([refresh(), load(0)])
    }
  }
  catch (e) {
    if (alive)
      syncError.value = errorMessage(e)
  }
  finally { polling = false }
}
useIntervalFn(() => {
  if (!document.hidden)
    void pollSync()
}, 2000)
async function stopSync() {
  if (!job.value || stopping.value)
    return
  try {
    await teamDesk('stop_mail_sync', { id: job.value.id })
    await pollSync()
  }
  catch (e) { toast.error(errorMessage(e)) }
}
async function removeMailbox() {
  if (!removing.value || busy.value)
    return
  busy.value = true
  try {
    await teamDesk('save_mailbox', { mailbox: removing.value.mailbox, revision: removing.value.revision, settings: null })
    removing.value = undefined
    await Promise.all([refresh(), load(0)])
  }
  catch (e) { toast.error(errorMessage(e)) }
  finally { busy.value = false }
}
async function refresh() {
  boxRequest?.abort()
  const request = new AbortController()
  boxRequest = request
  refreshing.value = true
  try {
    const next = await teamDesk('mailboxes', {}, request.signal)
    if (request.signal.aborted)
      return
    boxes.value = next
    mailboxError.value = ''
    if (opened.value && !next.some(b => b.mailbox === opened.value?.mailbox))
      mailOpen.value = false
    if (mailbox.value && !boxes.value.some(b => b.mailbox === mailbox.value))
      mailbox.value = ''
  }
  catch (e) {
    if (request.signal.aborted)
      return
    boxes.value = []
    selected.value.clear()
    mailOpen.value = false
    mailboxError.value = errorMessage(e)
  }
  finally {
    if (!request.signal.aborted)
      refreshing.value = false
  }
}
async function refreshList() {
  if (busy.value || refreshing.value)
    return
  results.value = {}
  await Promise.all([refresh(), load()])
}
async function sync(target: Mailbox[], older = false) {
  if (busy.value || syncing.value || refreshing.value || !target.length)
    return
  busy.value = true
  try {
    await teamDesk('start_mail_sync', { mailboxes: target.map(b => b.mailbox), older })
    await pollSync()
  }
  catch (e) { toast.error(errorMessage(e)) }
  finally {
    busy.value = false
  }
}
async function read(row: MailSummary) {
  if (busy.value)
    return
  busy.value = true
  try {
    const result = await teamDesk('read_mail', { id: row.id })
    if (!alive)
      return
    opened.value = row
    body.value = result.body
    mailOpen.value = true
    if (!row.read)
      await Promise.all([refresh(), load()])
  }
  catch (e) {
    toast.error(errorMessage(e))
  }
  finally {
    busy.value = false
  }
}
async function remove() {
  if (busy.value || !selected.value.size)
    return
  busy.value = true
  try {
    await teamDesk('delete_mail', { ids: [...selected.value] })
    deleting.value = false
    selected.value.clear()
    await Promise.all([refresh(), load()])
  }
  catch (e) {
    toast.error(errorMessage(e))
  }
  finally {
    busy.value = false
  }
}
void refresh()
void pollSync()
</script>

<template>
  <section class="min-w-0 space-y-3 text-cp-sm">
    <div class="flex min-w-0 flex-wrap items-center gap-2">
      <BaseIconButton label="添加收件邮箱" :disabled="busy" @click="editing = undefined; editorOpen = true">
        <Plus class="size-4" />
      </BaseIconButton>
      <BaseSelect v-model="mailbox" class="min-w-0 flex-1" :options="options" aria-label="收件邮箱" :disabled="busy" />
      <BaseButton v-if="!syncing" :disabled="busy || refreshing || !targets.length" @click="sync(targets)">
        {{ mailbox ? '同步邮箱' : '同步全部邮箱' }}
      </BaseButton>
      <template v-else>
        <span role="status">同步 {{ completed }}/{{ total }}</span>
        <BaseButton variant="secondary" :disabled="stopping" @click="stopSync">
          {{ stopping ? '正在停止' : '停止后续同步' }}
        </BaseButton>
      </template>
      <BaseIconButton label="刷新邮件列表" title="刷新邮件列表" :disabled="busy || loading || refreshing" @click="refreshList">
        <RefreshCw class="size-4" />
      </BaseIconButton>
    </div>
    <p v-if="syncError" role="alert" class="text-cp-error">
      {{ syncError }}
    </p>
    <p v-if="mailboxError" role="alert" class="text-cp-error">
      {{ mailboxError }}
    </p>
    <p v-else-if="!boxes.length && !refreshing" class="py-4 text-cp-text-secondary">
      暂无已授权的收件邮箱
    </p>
    <div class="max-h-56 divide-y divide-cp-border-secondary overflow-y-auto">
      <div v-for="box in targets" :key="box.mailbox" class="flex min-w-0 flex-wrap items-center gap-2 py-2">
        <div class="min-w-0 flex-1 basis-44 break-all">
          <strong>{{ box.mailbox }}</strong>
          <div class="text-cp-xs text-cp-text-secondary">
            未读 {{ box.unread }} / {{ box.count }} · {{ box.checkedAt ? formatDateTime(box.checkedAt) : '未同步' }}
          </div>
        </div>
        <span :class="['ok', 'unchecked'].includes(box.state) ? 'text-cp-text-secondary' : 'text-cp-warning'">{{ results[box.mailbox] || labels[box.state] }}</span>
        <BaseButton v-if="box.more" variant="secondary" size="sm" :disabled="busy || syncing" @click="sync([box], true)">
          收取更早邮件
        </BaseButton>
        <BaseIconButton :label="`修改 ${box.mailbox} 收件配置`" :disabled="busy" @click="editing = box; editorOpen = true">
          <Pencil class="size-4" />
        </BaseIconButton>
        <BaseIconButton :label="`移除 ${box.mailbox} 收件配置`" :disabled="busy" @click="removing = box">
          <Trash2 class="size-4" />
        </BaseIconButton>
        <BaseIconButton :label="`同步 ${box.mailbox}`" :disabled="busy || syncing" @click="sync([box])">
          <RefreshCw class="size-4" />
        </BaseIconButton>
      </div>
    </div>
    <template v-if="boxes.length && !mailboxError">
      <div class="flex min-w-0 flex-wrap items-center gap-2">
        <BaseInput v-model="search" class="min-w-40 flex-1" placeholder="搜索发件人、主题、正文或邮箱" aria-label="搜索邮件" clearable @keydown.enter="filter = search.trim()" @update:model-value="v => { if (!v) filter = '' }" />
        <BaseButton variant="secondary" :loading="loading" @click="filter === search.trim() ? load(0) : filter = search.trim()">
          查询邮件
        </BaseButton>
        <BaseSelect v-model="category" class="w-36" :options="[{ value: '', label: '全部分类' }, ...Object.entries(categories).map(([value, label]) => ({ value, label }))]" aria-label="邮件分类" />
        <BaseCheckbox v-model="unread" label="仅未读" show-label />
      </div>
      <div class="flex items-center gap-2">
        <BaseCheckbox label="本页邮件" show-label :disabled="!rows.length || busy" :model-value="!!rows.length && selected.size === rows.length" @update:model-value="v => selected = toggleSelection(selected, rows.map(r => r.id), v)" />
        <BaseButton variant="secondary" :disabled="loading || busy || !selected.size" @click="deleting = true">
          <template #icon>
            <Trash2 class="size-4" />
          </template>
          删除本地副本（{{ selected.size }}）
        </BaseButton>
      </div>
      <p v-if="error" role="alert" class="text-cp-error">
        {{ error }}
      </p>
      <p v-else-if="boxes.length && !rows.length && !loading" class="text-cp-text-secondary">
        暂无匹配的邮件
      </p>
      <div class="divide-y divide-cp-border-secondary">
        <div v-for="r in rows" :key="r.id" class="flex min-w-0 items-center gap-3 py-3">
          <BaseCheckbox :label="`选择邮件 ${r.subject}`" :model-value="selected.has(r.id)" :disabled="busy" @update:model-value="v => selected = toggleSelection(selected, [r.id], v)" />
          <button type="button" class="grid min-w-0 flex-1 gap-1 text-left [overflow-wrap:anywhere] hover:text-cp-link md:grid-cols-[1fr_auto]" :disabled="busy" @click="read(r)">
            <span :class="{ 'font-semibold': !r.read }"><span v-if="!r.read" class="mr-2 text-cp-primary">未读</span>{{ r.subject || '无主题' }}</span>
            <time class="text-cp-xs text-cp-text-secondary">{{ formatDateTime(r.receivedAt) }}</time>
            <span class="text-cp-xs text-cp-text-secondary">{{ categories[r.category] }} · {{ r.sender }} → {{ r.mailbox }}</span>
          </button>
        </div>
      </div>
      <DeskPages :page="page" :more="more" :loading="loading" @change="load" />
    </template>
    <MailboxEditor v-model="editorOpen" :mailbox="editing" @saved="refreshList" />
    <BaseConfirmModal :model-value="!!removing" title="移除收件配置" destructive :loading="busy" @update:model-value="v => { if (!v) removing = undefined }" @confirm="removeMailbox">
      {{ removing?.mailbox }}
    </BaseConfirmModal>
    <BaseModal v-model="mailOpen" title="邮件详情" size="lg">
      <div v-if="opened" class="space-y-3 [overflow-wrap:anywhere]">
        <strong>{{ opened.subject || '无主题' }}</strong>
        <div class="text-cp-xs text-cp-text-secondary">
          {{ opened.sender }} → {{ opened.mailbox }} · {{ formatDateTime(opened.receivedAt) }}
        </div>
        <div class="whitespace-pre-wrap border-t border-cp-border-secondary pt-3 text-cp-sm">
          {{ body || '无正文' }}
        </div>
      </div>
    </BaseModal>
    <BaseConfirmModal v-model="deleting" title="删除本地邮件副本" destructive :loading="busy" :confirm-disabled="!selected.size" @confirm="remove">
      将删除 {{ selected.size }} 封本地副本，原邮箱保留，后续同步跳过已删除副本。
    </BaseConfirmModal>
  </section>
</template>
