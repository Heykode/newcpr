<script setup lang="ts">
import { KeyRound, Trash2 } from '@lucide/vue'
import { shallowRef, watch } from 'vue'

import ApiKeyResultDialog from '@/components/ApiKeyResultDialog.vue'
import BaseButton from '@/components/base/BaseButton.vue'
import BaseCard from '@/components/base/BaseCard.vue'
import BaseMotionIcon from '@/components/base/BaseMotionIcon.vue'
import { t } from '@/i18n'

interface AdminApiKeyStatus {
  exists: boolean
}

defineProps<{
  status: AdminApiKeyStatus
  loading: boolean
  regenerating: boolean
  deleting: boolean
}>()

const emit = defineEmits<{
  regenerate: []
  requestDelete: []
}>()
const generatedKey = defineModel<string>('generatedKey', { required: true })
const showResult = shallowRef(false)
watch(generatedKey, (key) => {
  if (key)
    showResult.value = true
})
function clearResult() {
  if (!showResult.value)
    generatedKey.value = ''
}
</script>

<template>
  <BaseCard :title="t('settings.adminApiKey.adminApiKey')" :description="t('settings.adminApiKey.description')">
    <template #actions>
      <div class="flex flex-wrap items-center gap-2">
        <BaseButton
          variant="secondary"
          :loading="regenerating"
          :disabled="loading || deleting"
          @click="emit('regenerate')"
        >
          <template #icon>
            <KeyRound class="size-4" />
          </template>
          {{ status.exists ? '重新生成' : '生成' }}
        </BaseButton>
        <BaseButton
          variant="destructive"
          :disabled="loading || regenerating || !status.exists"
          @click="emit('requestDelete')"
        >
          <template #icon>
            <Trash2 class="size-4" />
          </template>
          {{ t('common.actions.delete') }}
        </BaseButton>
      </div>
    </template>

    <div class="grid max-w-6xl gap-4">
      <div class="flex min-h-16 items-center justify-between gap-4 rounded-cp bg-cp-fill-quaternary px-4 py-3">
        <div class="flex min-w-0 items-center gap-3">
          <BaseMotionIcon
            class="inline-flex size-9 shrink-0 items-center justify-center rounded-cp bg-cp-bg-container text-cp-cyan-solid shadow-cp-tertiary"
          >
            <KeyRound class="size-4" />
          </BaseMotionIcon>
          <div class="min-w-0">
            <p class="m-0 text-cp leading-[1.15] font-bold text-cp-text">
              {{ status.exists ? t('common.status.enabled') : t('settings.adminApiKey.notGenerated') }}
            </p>
            <p class="mt-1.5 mb-0 text-cp-sm leading-snug font-emphasis wrap-anywhere text-cp-text-secondary">
              {{
                loading
                  ? t('common.status.loading')
                  : status.exists
                    ? t('settings.adminApiKey.enabledDescription')
                    : t('settings.adminApiKey.disabledDescription')
              }}
            </p>
          </div>
        </div>
      </div>
    </div>
  </BaseCard>
  <ApiKeyResultDialog
    v-model="showResult"
    :created-key="generatedKey"
    :title="t('settings.adminApiKey.generated')"
    :description="t('settings.adminApiKey.enabledDescription')"
    :notice="t('settings.adminApiKey.generatedNotice')"
    masked
    @closed="clearResult"
  />
</template>
