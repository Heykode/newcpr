<script setup lang="ts">
import type { MaintenanceView } from '@/api/modules/relogin'
import { computed, shallowRef, watch } from 'vue'
import { getReloginHistory } from '@/api/modules/relogin'
import { formatDateTime } from '@/utils/date'
import { maintenanceLabels } from '../maintenance'

const props = defineProps<{ view?: MaintenanceView, entryId?: string }>()
const previous = shallowRef<{ at?: string | null, issue?: string }>({})
const active = computed(() => props.view?.action === 'rotate_totp' && ['queued', 'running'].includes(props.view.state))
const updatedAt = computed(() => props.view?.totpUpdatedAt ?? previous.value.at)

// For legacy unresolved entries, consult only the selected account's safe history.
watch([() => props.entryId, () => props.view?.totpUpdatedAt, () => props.view?.uncertain, () => props.view?.totpIssue?.at], async ([id, updated, uncertain], _, onCleanup) => {
  previous.value = {}
  if (!id || updated || !uncertain || props.view?.totpIssue)
    return
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  try {
    const { items } = await getReloginHistory(id, undefined, { signal: controller.signal, silent: true })
    if (controller.signal.aborted)
      return
    const last = items.find(item => item.operation && ['rotate_totp', 'disable_totp', 'prepare_totp', 'activate_totp', 'edit_material', 'logout_all', 'logout_and_relogin', 'revoke_device'].includes(item.operation))
    const activation = items.find(item => item.result === 'succeeded' && (item.operation === 'activate_totp' || item.operation === 'rotate_totp'))
    previous.value = {
      at: activation?.finishedAt,
      issue: last?.operation?.endsWith('_totp') && last.result === 'failed' ? maintenanceLabels[last.operation] : undefined,
    }
  }
  catch {
    // A history failure must not hide the unresolved flag.
  }
}, { immediate: true })
</script>

<template>
  <div v-if="view && (updatedAt || view.uncertain || view.totpIssue || view.pendingTotp)" class="grid min-w-0 gap-1 break-words text-cp-sm" aria-live="polite">
    <span v-if="updatedAt" class="text-cp-text-secondary">上次确认激活：{{ formatDateTime(updatedAt) }}</span>
    <span v-if="!active && view.uncertain" class="font-medium text-cp-warning-text">
      <template v-if="view.totpProgress && view.state === 'uncertain'">
        {{ view.pendingTotp ? '候选密钥已保留，' : '' }}请勿重复提交
      </template>
      <template v-else>
        {{ previous.issue ?? '上次变更' }}：结果待核实，请勿重复提交
      </template>
    </span>
    <span v-if="!active && view.totpIssue && view.totpIssue.message !== view.message" class="text-cp-warning-text">{{ formatDateTime(view.totpIssue.at) }} · {{ view.totpIssue.message }}</span>
    <span v-if="view.pendingTotp && !active && !(view.totpProgress && view.uncertain && view.state === 'uncertain')" class="text-cp-warning-text">{{ view.uncertain ? '候选密钥已保留' : '候选密钥待激活' }}</span>
  </div>
</template>
