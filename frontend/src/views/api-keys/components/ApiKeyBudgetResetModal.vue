<script setup lang="ts">
import type { ApiKey, ApiKeyBudgetPeriod } from '@/api'
import BaseConfirmModal from '@/components/base/BaseConfirmModal.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import { t } from '@/i18n'

defineProps<{ apiKey: ApiKey | null, loading: boolean }>()
const emit = defineEmits<{ confirm: [] }>()
const open = defineModel<boolean>({ default: false })
const period = defineModel<ApiKeyBudgetPeriod>('period', { default: 'all' })
function selectPeriod(value: string) {
  if (value === 'daily' || value === 'weekly' || value === 'all')
    period.value = value
}
</script>

<template>
  <BaseConfirmModal
    v-model="open"
    title="重置已用额度"
    description="保留限额和历史费用记录，清空所选周期用量，并立即从重置时刻开启 24 小时或 7 天的新窗口，重置后完成的请求仍会计费。"
    :confirm-text="t('keys.budgetReset.confirmReset')"
    :loading="loading"
    :confirm-disabled="!apiKey"
    @confirm="emit('confirm')"
  >
    <p class="mt-0 break-all">
      {{ apiKey?.name }}
    </p>
    <BaseSegmented
      :model-value="period"
      label="重置周期"
      :disabled="loading"
      :options="[
        { label: '日额度', value: 'daily' },
        { label: '周额度', value: 'weekly' },
        { label: '日与周', value: 'all' },
      ]"
      @update:model-value="selectPeriod"
    />
  </BaseConfirmModal>
</template>
