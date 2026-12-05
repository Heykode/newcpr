<script setup lang="ts">
import type { QualityRuleConfig } from '@/api/modules/quality-ops'
import { computed } from 'vue'
import AccountTemplatePicker from '@/components/account-templates/AccountTemplatePicker.vue'
import FormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseSelect from '@/components/base/BaseSelect.vue'

const props = defineProps<{ disabled: boolean }>()
const config = defineModel<QualityRuleConfig>({ required: true })
const action = computed({
  get: () => config.value.recoveryAction ?? (config.value.autoRestore ? '' : 'none'),
  set: (value: string) => {
    if (value !== 'none' && value !== 'apply_account_template')
      return
    config.value = { ...config.value, recoveryAction: value, autoRestore: false, recoveryTemplate: value === 'none' ? null : config.value.recoveryTemplate }
  },
})
const template = computed({
  get: () => config.value.recoveryTemplate ?? null,
  set: (value) => { config.value = { ...config.value, recoveryTemplate: value } },
})
const excludedIds = computed(() => config.value.failureAction === 'apply_account_template' && config.value.failureTemplate ? [config.value.failureTemplate.id] : [])
</script>

<template>
  <div class="grid min-w-0 gap-3">
    <FormItem label="后续恢复执行动作">
      <BaseSelect v-model="action" :disabled="props.disabled" placeholder="旧版自动恢复（尚未选择新动作）" :options="[{ value: 'none', label: '不恢复（保持原样）' }, { value: 'apply_account_template', label: '应用账号模板' }]" aria-label="后续恢复执行动作" />
    </FormItem>
    <AccountTemplatePicker v-if="action === 'apply_account_template'" v-model="template" label="恢复账号模板" :disabled="props.disabled" live :exclude-ids="excludedIds" :summary="false" compact />
    <p v-if="action === ''" class="text-xs text-cp-text-secondary">
      未选择新动作时保留旧版恢复方式。
    </p>
  </div>
</template>
