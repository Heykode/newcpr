<script setup lang="ts">
import type { EnrollmentCondition } from '@/api/modules/relogin'
import type { SelectOption } from '@/components/base/controls/select-types'
import { useDebounceFn } from '@vueuse/core'
import { computed, onMounted, onScopeDispose, shallowRef, watch } from 'vue'
import { getAccounts } from '@/api/modules/accounts'
import { getQualityMonitoring } from '@/api/modules/quality-ops'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCheckbox from '@/components/base/BaseCheckbox.vue'
import BaseNumberInput from '@/components/base/BaseNumberInput.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { useRequestState } from '@/composables/useRequestState'
import { accountIdentityLabel } from '@/utils/accountIdentity'
import { conditionKeys, conditionLabels } from '../enrollment-plan'

const props = defineProps<{ disabled: boolean, initialLabel?: string }>()
const accountId = defineModel<string>('accountId')
const monitorBinding = defineModel<string>('monitorBinding')
const usedPercent = defineModel<number>('usedPercent', { required: true })
const weekly = defineModel<boolean>('weekly', { required: true })
const conditions = defineModel<EnrollmentCondition[]>('conditions', { required: true })
const probeWarning = shallowRef('')
function toggle(key: EnrollmentCondition, enabled: boolean) {
  conditions.value = conditionKeys.filter(item => item === key ? enabled : conditions.value.includes(item))
}
watch([accountId, () => conditions.value.includes('quality_abnormal')], async ([id, enabled], _, onCleanup) => {
  probeWarning.value = ''
  if (!id || !enabled)
    return
  const controller = new AbortController()
  onCleanup(() => controller.abort())
  try {
    const result = await getQualityMonitoring([id], { silent: true, signal: controller.signal })
    if (controller.signal.aborted)
      return
    const probe = result[id]
    if (probe?.detectionMode !== 'state_probe')
      probeWarning.value = '监控账号未配置状态探针'
    else if (!probe.enabled)
      probeWarning.value = '监控账号的状态探针已暂停'
  }
  catch {
    if (!controller.signal.aborted)
      probeWarning.value = '暂时无法读取状态探针'
  }
}, { immediate: true })
type MonitorOption = SelectOption & { binding?: string }
const items = shallowRef<MonitorOption[]>([])
const selected = shallowRef<MonitorOption | undefined>(accountId.value && props.initialLabel ? { value: accountId.value, label: props.initialLabel, binding: monitorBinding.value } : undefined)
const changed = shallowRef(false)
const search = shallowRef('')
const page = shallowRef(0)
const totalPages = shallowRef(0)
let disposed = false
onScopeDispose(() => {
  disposed = true
})
const request = useRequestState()
const { error, loading } = request
const options = computed(() => {
  const saved = selected.value ?? (accountId.value ? { value: accountId.value, label: '已保存的监控账号' } : undefined)
  return saved && !items.value.some(item => item.value === saved.value) ? [saved, ...items.value] : items.value
})

async function load(reset = false) {
  if (disposed || (!reset && loading.value))
    return
  if (reset) {
    request.invalidate()
    page.value = 0
    items.value = []
  }
  const id = request.start()
  try {
    const result = await getAccounts({ provider: 'openai', page: page.value + 1, pageSize: 50, search: search.value.trim() }, { silent: true, signal: request.signal })
    if (!request.isCurrent(id))
      return
    const next = result.items.filter(account => account.authenticationKind === 'oauth').map(account => ({
      value: account.id,
      label: accountIdentityLabel(account),
      description: account.email ?? undefined,
      binding: account.monitorBinding,
      disabled: !account.monitorBinding,
    }))
    items.value = [...items.value, ...next]
    const current = next.find(item => item.value === accountId.value)
    if (current && current.binding !== monitorBinding.value) {
      choose(undefined)
      changed.value = true
    }
    else if (current) {
      selected.value = current
    }
    page.value = result.page.page
    totalPages.value = result.page.totalPages
  }
  catch (cause) { request.fail(id, cause) }
  finally { request.finish(id) }
}
const searchAccounts = useDebounceFn(() => load(true), 250)
function filter(value: string) {
  search.value = value
  items.value = []
  page.value = 0
  totalPages.value = 0
  request.invalidate()
  void searchAccounts()
}
function choose(value: string | undefined) {
  const item = items.value.find(item => item.value === value) ?? (selected.value?.value === value ? selected.value : undefined)
  selected.value = item
  accountId.value = item?.value
  monitorBinding.value = item?.binding
  changed.value = false
}
onMounted(() => load(true))
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <div class="grid min-w-0 gap-1.5">
      <span id="quota-account-label" class="text-cp-sm font-medium">监控 Codex 账号</span>
      <BaseSelect :model-value="accountId" :options="options" :disabled="props.disabled" :loading="loading" filterable remote aria-labelledby="quota-account-label" placeholder="搜索并选择号池账号" empty-text="没有匹配的 Codex 账号" @update:model-value="choose" @query-change="filter" />
      <span v-if="changed" class="text-cp-sm text-cp-warning" role="status">监控账号身份已变化，请重新选择</span>
      <div v-if="error || page < totalPages" class="flex items-center justify-between gap-2">
        <span v-if="error" class="text-cp-sm text-cp-error" role="alert">{{ error }}</span>
        <BaseButton size="sm" :disabled="props.disabled || loading" @click="load(!!error)">
          {{ error ? '重新加载' : '加载更多账号' }}
        </BaseButton>
      </div>
    </div>
    <fieldset class="m-0 grid min-w-0 gap-3 border-0 p-0 text-cp-sm sm:grid-cols-2">
      <legend class="mb-2 p-0 font-medium">
        满足任一条件即触发
      </legend>
      <div class="flex flex-wrap items-center gap-2 sm:col-span-2">
        <BaseCheckbox v-model="weekly" label="周额度已用达到" show-label :disabled="props.disabled" />
        <BaseNumberInput v-model="usedPercent" label="周额度已使用阈值" :min="1" :max="100" unit="%" :disabled="props.disabled || !weekly" />
      </div>
      <BaseCheckbox v-for="key in conditionKeys" :key="key" :model-value="conditions.includes(key)" :label="conditionLabels[key]" show-label :disabled="props.disabled" @update:model-value="toggle(key, $event)" />
      <span v-if="probeWarning" class="text-cp-warning sm:col-span-2" role="status">{{ probeWarning }}</span>
    </fieldset>
  </div>
</template>
