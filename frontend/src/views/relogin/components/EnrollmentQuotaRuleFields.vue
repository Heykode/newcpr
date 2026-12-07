<script setup lang="ts">
import type { SelectOption } from '@/components/base/controls/select-types'
import { useDebounceFn } from '@vueuse/core'
import { computed, onMounted, onScopeDispose, shallowRef } from 'vue'
import { getAccounts } from '@/api/modules/accounts'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseNumberInput from '@/components/base/BaseNumberInput.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'
import { useRequestState } from '@/composables/useRequestState'
import { accountIdentityLabel } from '@/views/accounts/utils/accountIdentity'

const props = defineProps<{ disabled: boolean, initialLabel?: string }>()
const accountId = defineModel<string>('accountId')
const usedPercent = defineModel<number>('usedPercent', { required: true })
const items = shallowRef<SelectOption[]>([])
const selected = shallowRef<SelectOption | undefined>(accountId.value && props.initialLabel ? { value: accountId.value, label: props.initialLabel } : undefined)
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
    const next = result.items.filter(account => account.authenticationKind === 'oauth').map(account => ({ value: account.id, label: accountIdentityLabel(account), description: account.email ?? undefined }))
    items.value = [...items.value, ...next]
    selected.value = items.value.find(item => item.value === accountId.value) ?? selected.value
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
  selected.value = items.value.find(item => item.value === value)
  accountId.value = value
}
onMounted(() => load(true))
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <div class="grid min-w-0 gap-1.5">
      <span id="quota-account-label" class="text-cp-sm font-medium">监控 Codex 账号</span>
      <BaseSelect :model-value="accountId" :options="options" :disabled="props.disabled" :loading="loading" filterable remote aria-labelledby="quota-account-label" placeholder="搜索并选择号池账号" empty-text="没有匹配的 Codex 账号" @update:model-value="choose" @query-change="filter" />
      <div v-if="error || page < totalPages" class="flex items-center justify-between gap-2">
        <span v-if="error" class="text-cp-sm text-cp-error" role="alert">{{ error }}</span>
        <BaseButton size="sm" :disabled="props.disabled || loading" @click="load(!!error)">
          {{ error ? '重新加载' : '加载更多账号' }}
        </BaseButton>
      </div>
    </div>
    <div class="flex flex-wrap items-center gap-2 text-cp-sm">
      <span>周额度已使用达到</span>
      <BaseNumberInput v-model="usedPercent" label="周额度已使用阈值" :min="1" :max="100" unit="%" :disabled="props.disabled" />
      <span>后入池</span>
    </div>
  </div>
</template>
