<script setup lang="ts">
import type { BatchMaintenanceAction, ReloginBatchResult, ReloginEntry } from '@/api/modules/relogin'
import { computed, shallowRef } from 'vue'
import { maintainReloginBatch } from '@/api/modules/relogin'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseModal from '@/components/base/BaseModal/index.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { errorMessage } from '@/utils/async'
import { maintenanceBusy, maintenanceLabels, maintenanceResult } from '../maintenance'
import ReloginWorkspaceCard from './ReloginWorkspaceCard.vue'

const props = defineProps<{ ids: string[], entries: ReloginEntry[] }>()
const emit = defineEmits<{ close: [], changed: [], maintain: [entry: ReloginEntry, tab: string] }>()
const open = shallowRef(true)
const tab = shallowRef('session')
const tabs = [{ label: '登录与授权', value: 'session' }, { label: '设备', value: 'devices' }, { label: '工作区', value: 'workspaces' }, { label: '安全维护', value: 'security' }]
const actions: Record<string, { action: BatchMaintenanceAction, label: string }[]> = {
  session: [{ action: 'check_session', label: '检查 Web 会话' }, { action: 'authorize', label: '获取新凭据' }, { action: 'force_login', label: '密码与 2FA 重登' }, { action: 'logout_and_relogin', label: '退出并重登' }],
  devices: [{ action: 'devices', label: '刷新设备' }, { action: 'logout_all', label: '退出全部设备' }],
  workspaces: [{ action: 'workspaces', label: '刷新工作区' }],
  security: [{ action: 'security', label: '核对安全状态' }, { action: 'rotate_totp', label: '更换 2FA' }],
}
// IDs are frozen when the parent opens this dialog; live rows only refresh progress.
const rows = computed(() => props.ids.map(id => ({ id, entry: props.entries.find(row => row.id === id) })))
const busy = shallowRef(false)
const failure = shallowRef('')
const confirmation = shallowRef(false)
const pending = shallowRef<{ action: BatchMaintenanceAction, revisions: Record<string, number> } | null>(null)
const results = shallowRef<ReloginBatchResult[]>([])
const unavailable = computed(() => busy.value || !rows.value.some(({ entry }) => entry && !maintenanceBusy(entry)))
function choose(action: BatchMaintenanceAction) {
  if (unavailable.value)
    return
  pending.value = { action, revisions: Object.fromEntries(rows.value.filter(({ entry }) => entry).map(({ entry }) => [entry!.id, entry!.revision])) }
  if (['logout_all', 'logout_and_relogin', 'rotate_totp'].includes(action))
    confirmation.value = true
  else
    void run()
}
async function run() {
  if (busy.value || !pending.value)
    return
  const command = pending.value
  busy.value = true
  failure.value = ''
  results.value = []
  try {
    results.value = await maintainReloginBatch({ ...command, ...(['logout_all', 'logout_and_relogin', 'rotate_totp'].includes(command.action) ? { confirm: 'maintain_account' } : {}) })
    confirmation.value = false
    pending.value = null
  }
  catch (error) {
    failure.value = errorMessage(error, '批量维护提交失败，请刷新后核对各账号状态')
    confirmation.value = false
    pending.value = null
  }
  finally {
    busy.value = false
    emit('changed')
  }
}
function resultFor(id: string) {
  return results.value.find(row => row.id === id)
}
</script>

<template>
  <BaseModal v-model="open" :title="`批量账号维护 · ${ids.length} 个账号`" description="操作仅用于本次勾选的账号" size="lg" @after-leave="emit('close')">
    <BaseSegmented v-model="tab" label="维护项目" :options="tabs" class="mb-5 w-full" />
    <div class="mb-4 flex flex-wrap gap-2">
      <BaseButton v-for="item in actions[tab]" :key="item.action" :disabled="unavailable" :loading="busy" :variant="item.action === 'rotate_totp' ? 'primary' : 'secondary'" @click="choose(item.action)">
        {{ item.label }}
      </BaseButton>
      <BaseButton :disabled="busy" @click="emit('changed')">
        刷新进度
      </BaseButton>
    </div>
    <p v-if="failure" role="alert" class="break-words text-cp-error">
      {{ failure }}
    </p>
    <p v-if="results.length" role="status" class="text-cp-sm text-cp-text-secondary">
      已受理 {{ results.filter(row => row.success).length }} 个，未受理 {{ results.filter(row => !row.success).length }} 个
    </p>
    <div class="grid gap-3">
      <details v-for="row in rows" :key="row.id" class="min-w-0 rounded-cp border border-cp-border-secondary p-3">
        <summary class="cursor-pointer break-words text-cp-sm">
          <strong>{{ row.entry?.displayName || row.entry?.email || '账号已删除' }}</strong>
          <span v-if="row.entry" class="ml-2" :class="maintenanceResult(row.entry).tone">{{ maintenanceResult(row.entry).label }}</span>
        </summary>
        <div class="mt-3 grid min-w-0 gap-3 text-cp-sm">
          <p v-if="resultFor(row.id) && !resultFor(row.id)?.success" class="m-0 break-words text-cp-error">
            {{ resultFor(row.id)?.message }}
          </p>
          <p v-if="row.entry?.maintenance?.message" class="m-0 break-words text-cp-text-secondary">
            {{ row.entry.maintenance.message }}
          </p>
          <template v-if="tab === 'devices'">
            <div v-for="device in row.entry?.maintenance?.devices ?? []" :key="device.id" class="break-words">
              {{ device.name }} · {{ device.platform || '平台未知' }}{{ device.current ? ' · 当前设备' : '' }}
            </div>
          </template>
          <template v-else-if="tab === 'workspaces'">
            <ReloginWorkspaceCard v-for="workspace in row.entry?.maintenance?.workspaces ?? []" :key="workspace.id" :workspace="workspace" />
            <BaseButton v-if="row.entry" size="sm" :disabled="busy || maintenanceBusy(row.entry)" @click="emit('maintain', row.entry, 'workspaces')">
              选择此账号工作区
            </BaseButton>
          </template>
          <template v-else-if="tab === 'security'">
            <span>2FA {{ row.entry?.maintenance?.totpEnabled == null ? '未核对' : row.entry.maintenance.totpEnabled ? '已启用' : '未启用' }}</span>
            <BaseButton v-if="row.entry" size="sm" :disabled="busy || maintenanceBusy(row.entry)" @click="emit('maintain', row.entry, 'security')">
              查看单账号维护
            </BaseButton>
          </template>
        </div>
      </details>
    </div>
    <BaseConfirmModal v-model="confirmation" :title="pending ? `批量${maintenanceLabels[pending.action]}` : '确认批量维护'" :loading="busy" @confirm="run">
      <p>将操作本次选择的 {{ pending ? Object.keys(pending.revisions).length : 0 }} 个账号。</p>
      <p v-if="pending?.action === 'rotate_totp'">
        每个账号分别更换 2FA，激活成功后自动更新账号资料；中途失败或结果不确定时停止该账号并保留进度。
      </p>
      <p v-else-if="pending?.action === 'logout_all'">
        退出所选账号的全部设备，并暂停它们的自动重登；主动重新授权后恢复。
      </p>
      <p v-else>
        退出所选账号的全部设备后，进入原有重登队列。
      </p>
    </BaseConfirmModal>
  </BaseModal>
</template>
