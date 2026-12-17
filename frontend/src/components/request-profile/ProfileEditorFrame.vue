<script setup lang="ts">
import type { RequestProfilePreview } from '@/api'
import { createReusableTemplate } from '@vueuse/core'
import { useI18n } from 'vue-i18n'
import BaseCard from '@/components/base/BaseCard.vue'
import BaseSegmented from '@/components/base/BaseSegmented.vue'
import RequestProfilePreviewPanel from './RequestProfilePreviewPanel.vue'

defineProps<{
  allowInherit: boolean
  sideBySide?: boolean
  allowPreserve: boolean
  allowPassthrough: boolean
  sourceDisabled: boolean
  sourceLabel?: string
  loadError: string
  showFields: boolean
  showPreview: boolean
  passthrough: boolean
  preview?: RequestProfilePreview
  previewing: boolean
  needsInput: boolean
}>()

const { t } = useI18n({ useScope: 'global' })
const source = defineModel<string>({ required: true })
const [DefineContent, ProfileContent] = createReusableTemplate()
</script>

<template>
  <DefineContent>
    <p v-if="loadError" role="alert" class="m-0 text-cp-sm text-cp-error">
      {{ loadError }}
    </p>
    <div
      v-else-if="showFields || showPreview"
      class="grid min-w-0 gap-4"
      :class="sideBySide ? '@5xl:has-[>:nth-child(2)]:grid-cols-2' : undefined"
    >
      <div v-if="showFields" class="grid min-w-0 gap-4">
        <slot />
      </div>
      <!-- 并排时跳过表单标签的高度和间距，预览从第一排输入框开始对齐 -->
      <RequestProfilePreviewPanel
        v-if="showPreview"
        :class="sideBySide && showFields ? '@5xl:mt-[calc(max(1rem,var(--cp-font-size))+0.5rem)]' : undefined"
        :preview="preview"
        :passthrough="passthrough"
        :previewing="previewing"
        :needs-version-input="needsInput"
      />
    </div>
  </DefineContent>

  <div v-if="allowInherit" class="@container grid min-w-0 gap-4">
    <div class="flex min-w-0 flex-wrap items-center justify-between gap-3">
      <BaseSegmented
        v-model="source"
        :label="sourceLabel ?? t('settings.clientProfile.clientIdentitySource')"
        class="max-w-full"
        :options="[
          ...(allowPreserve ? [{ label: t('settings.clientProfile.keep'), value: 'keep' }] : []),
          { label: t('settings.clientProfile.globalConfiguration'), value: 'global' },
          { label: t('settings.clientProfile.customConfiguration'), value: 'independent' },
          ...(allowPassthrough ? [{ label: t('settings.clientProfile.passthrough'), value: 'passthrough' }] : []),
        ]"
        :disabled="sourceDisabled"
      />
      <slot name="source-extra" />
    </div>
    <ProfileContent />
  </div>

  <BaseCard
    v-else
    class="@container"
    :title="t('settings.clientProfile.clientIdentity')"
    :description="t('settings.clientProfile.identityDescription')"
  >
    <template v-if="allowPassthrough" #actions>
      <BaseSegmented
        v-model="source"
        size="sm"
        :label="sourceLabel ?? t('settings.clientProfile.clientIdentitySource')"
        :options="[
          { label: t('settings.clientProfile.configuredIdentity'), value: 'independent' },
          { label: t('settings.clientProfile.passthrough'), value: 'passthrough' },
        ]"
        :disabled="sourceDisabled"
      />
    </template>
    <ProfileContent />
  </BaseCard>
</template>
