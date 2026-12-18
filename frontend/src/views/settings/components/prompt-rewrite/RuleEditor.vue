<script setup lang="ts">
import type { PromptRewritePreviewResult, PromptRewriteRule } from '@/api'
import { CircleAlert, Layers, LayoutGrid } from '@lucide/vue'
import { computed, ref, shallowRef, useId, useTemplateRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { previewPromptRewrite } from '@/api'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseFormItem from '@/components/base/BaseForm/FormItem.vue'
import BaseForm from '@/components/base/BaseForm/index.vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'
import BaseDialog from '@/components/base/BaseModal/index.vue'
import BasePopover from '@/components/base/BasePopover.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import BaseTextarea from '@/components/base/BaseTextarea.vue'
import ProviderSelect from '@/components/ProviderSelect.vue'
import { useRequestState } from '@/composables/useRequestState'
import { formatProviderLabel, isBuiltinProvider } from '@/providers/catalog'

const props = defineProps<{ rule?: PromptRewriteRule, disabled: boolean }>()
const emit = defineEmits<{ confirm: [rule: PromptRewriteRule] }>()
const open = defineModel<boolean>({ required: true })
const { t } = useI18n({ useScope: 'global' })
const formId = useId()
const formRef = useTemplateRef<InstanceType<typeof BaseForm>>('formElement')
const draft = ref<PromptRewriteRule>({
  name: '',
  providers: [],
  matchMode: 'prefix',
  pattern: '',
  replacement: '',
})
const sample = ref('')
const testOpen = ref(false)
const preview = shallowRef<PromptRewritePreviewResult>()
const requestState = useRequestState()
const { loading } = requestState
const modes = computed(() => [
  {
    value: 'prefix',
    label: t('settings.promptRewrite.prefixMode'),
  },
  {
    value: 'regex',
    label: t('settings.promptRewrite.regexMode'),
  },
])
const patternLabel = computed(() => draft.value.matchMode === 'regex'
  ? t('settings.promptRewrite.regexPattern')
  : t('settings.promptRewrite.matchPrefix'))
const leadingOptions = computed(() => {
  const all = {
    value: '',
    label: t('common.providers.all'),
    icon: LayoutGrid,
  }
  const providers = draft.value.providers
  if (!providers.length || (providers.length === 1 && isBuiltinProvider(providers[0])))
    return all
  // 已保存的组合或自定义上游继续使用原范围
  return [
    all,
    {
      value: providers.join(', '),
      label: providers.map(provider => formatProviderLabel(provider)).join(' + '),
      icon: Layers,
    },
  ]
})

watch(open, (value) => {
  if (value) {
    draft.value = {
      name: props.rule?.name ?? '',
      providers: [
        ...(props.rule?.providers ?? []),
      ],
      matchMode: props.rule?.matchMode ?? 'prefix',
      pattern: props.rule?.pattern ?? '',
      replacement: props.rule?.replacement ?? '',
    }
    sample.value = ''
    testOpen.value = false
    formRef.value?.clearValidate()
  }
}, { immediate: true })

watch([
  draft,
  sample,
  open,
  () => props.disabled,
], () => {
  requestState.invalidate()
  preview.value = undefined
}, { deep: true, flush: 'sync' })

function setProviders(value: string) {
  if (value !== draft.value.providers.join(', '))
    draft.value.providers = value ? [value] : []
}
function afterLeave() {
  if (open.value)
    return
  draft.value = { name: '', providers: [], matchMode: 'prefix', pattern: '', replacement: '' }
  sample.value = ''
  testOpen.value = false
  preview.value = undefined
}

async function checkRule(showResult: boolean) {
  if (props.disabled || loading.value || !open.value)
    return false
  const id = requestState.start()
  try {
    if (!await formRef.value?.validate().catch(() => false) || !requestState.isCurrent(id))
      return false
    if (!showResult && (draft.value.matchMode === 'prefix' || preview.value))
      return true
    const result = await previewPromptRewrite(draft.value, showResult ? sample.value : '', { signal: requestState.signal })
    if (!requestState.isCurrent(id))
      return false
    if (showResult)
      preview.value = result
    return true
  }
  catch { return false }
  finally { requestState.finish(id) }
}

async function confirm() {
  if (loading.value || !await checkRule(false))
    return
  emit('confirm', {
    ...draft.value,
    name: draft.value.name.trim(),
  })
  open.value = false
}
</script>

<template>
  <BaseDialog v-model="open" :title="rule ? t('settings.promptRewrite.editRule') : t('settings.promptRewrite.addRule')" size="xl" @after-leave="afterLeave">
    <BaseForm :id="formId" ref="formElement" as="form" :model="draft" novalidate @submit.stop.prevent="confirm">
      <BaseFormItem :label="t('settings.promptRewrite.ruleName')" prop="name" :show-message="false" :rules="{ required: true, whitespace: true, message: t('settings.promptRewrite.nameRequired') }" required>
        <BaseInput v-model="draft.name" :aria-label="t('settings.promptRewrite.ruleName')" :placeholder="t('settings.promptRewrite.namePlaceholder')" :disabled="disabled" />
      </BaseFormItem>
      <BaseFormItem :label="t('settings.promptRewrite.providers')">
        <ProviderSelect
          :model-value="draft.providers.join(', ')" :leading-option="leadingOptions"
          :aria-label="t('settings.promptRewrite.providers')" :disabled="disabled"
          @update:model-value="setProviders"
        />
      </BaseFormItem>
      <BaseFormItem :label="t('settings.promptRewrite.matchMode')">
        <template #label-extra>
          <BasePopover class="-my-1" trigger="hover-click" placement="top-start">
            <template #trigger="{ open: helpOpen }">
              <BaseIconButton variant="link" :label="t('settings.promptRewrite.matchHelp')" :aria-expanded="helpOpen" class="size-6!">
                <CircleAlert class="size-3.5" aria-hidden="true" />
              </BaseIconButton>
            </template>
            <div class="max-h-[65dvh] max-w-80 space-y-3 overflow-y-auto overscroll-contain px-3 py-2 text-cp-sm leading-relaxed text-cp-text-secondary">
              <div class="space-y-2">
                <p class="font-medium text-cp-text">
                  {{ t('settings.promptRewrite.prefixMode') }}
                </p>
                <p>{{ t('settings.promptRewrite.prefixHelp') }}</p>
              </div>
              <div class="space-y-2">
                <p class="font-medium text-cp-text">
                  {{ t('settings.promptRewrite.regexMode') }}
                </p>
                <p>{{ t('settings.promptRewrite.regexHelp') }}</p>
                <p>{{ t('settings.promptRewrite.captureHelp') }}</p>
                <p>{{ t('settings.promptRewrite.regexLimits') }}</p>
              </div>
              <div class="space-y-2">
                <p>{{ t('settings.promptRewrite.replacementHelp') }}</p>
                <p>{{ t('settings.promptRewrite.testHelp') }}</p>
              </div>
            </div>
          </BasePopover>
        </template>
        <BaseSegmented v-model="draft.matchMode" :options="modes" :aria-label="t('settings.promptRewrite.matchMode')" :disabled="disabled" />
      </BaseFormItem>
      <div class="grid min-w-0 gap-4 sm:grid-cols-2">
        <BaseFormItem :label="patternLabel" prop="pattern" :show-message="false" :rules="{ required: true, message: t('settings.promptRewrite.required') }" required>
          <BaseTextarea v-model="draft.pattern" :aria-label="patternLabel" :disabled="disabled" :rows="4" resize="vertical" />
        </BaseFormItem>
        <BaseFormItem :label="t('settings.promptRewrite.replacement')">
          <BaseTextarea v-model="draft.replacement" :aria-label="t('settings.promptRewrite.replacement')" :disabled="disabled" :rows="4" resize="vertical" />
        </BaseFormItem>
      </div>
      <details :open="testOpen" class="text-cp-sm text-cp-text-secondary" @toggle="testOpen = ($event.target as HTMLDetailsElement).open">
        <summary class="cursor-pointer font-medium">
          {{ t('settings.promptRewrite.testRule') }}
        </summary>
        <div class="mt-4">
          <BaseFormItem :label="t('settings.promptRewrite.sample')">
            <BaseTextarea v-model="sample" :aria-label="t('settings.promptRewrite.sample')" :disabled="disabled" :rows="3" resize="vertical" />
          </BaseFormItem>
          <BaseFormItem v-if="preview" :label="t('settings.promptRewrite.result')">
            <template #label-extra>
              <span role="status" class="text-cp-sm text-cp-text-tertiary">
                {{ preview.matched ? t('settings.promptRewrite.matched') : t('settings.promptRewrite.unmatched') }}
              </span>
            </template>
            <BaseTextarea :model-value="preview.output" :aria-label="t('settings.promptRewrite.result')" :rows="3" readonly resize="vertical" />
          </BaseFormItem>
        </div>
      </details>
    </BaseForm>
    <template #footer>
      <BaseButton v-if="testOpen" class="mr-auto" :disabled="disabled || loading" @click="checkRule(true)">
        {{ t('settings.promptRewrite.test') }}
      </BaseButton>
      <BaseButton @click="open = false">
        {{ t('common.actions.cancel') }}
      </BaseButton>
      <BaseButton type="submit" :form="formId" variant="primary" :disabled="disabled || loading">
        {{ t('common.actions.confirm') }}
      </BaseButton>
    </template>
  </BaseDialog>
</template>
