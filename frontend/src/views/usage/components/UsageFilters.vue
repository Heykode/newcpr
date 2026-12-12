<script setup lang="ts">
import { RefreshCw, Search } from '@lucide/vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import BaseInput from '@/components/base/BaseInput.vue'

import IconHintPopover from '@/components/IconHintPopover.vue'
import { t } from '@/i18n'

defineProps<{
  refreshing: boolean
  loading: boolean
  hideSearch?: boolean
}>()

const emit = defineEmits<{
  refresh: []
}>()

const search = defineModel<string>('search', { required: true })
</script>

<template>
  <div class="flex min-w-0 w-full items-center gap-3" role="group" :aria-label="t('usage.filters.label')">
    <div v-if="!hideSearch" class="min-w-0 flex-1 sm:w-96 sm:flex-none">
      <BaseInput v-model="search" placeholder="请求、Key ID / 可见前缀、账号或模型" aria-label="搜索使用记录：请求、Key ID / 可见前缀、账号或模型" class="w-full">
        <template #prefix>
          <Search class="size-4.5 text-cp-text-tertiary" />
        </template>
      </BaseInput>
    </div>

    <div class="ml-auto flex max-w-full flex-wrap items-center justify-end gap-2">
      <slot name="actions" />
      <IconHintPopover :label="t('usage.filters.refreshUsageHistory')">
        <template #trigger="{ label }">
          <BaseIconButton
            variant="ghost"
            size="md"
            :label="label"
            :loading="refreshing"
            :disabled="loading || refreshing"
            @click="emit('refresh')"
          >
            <template #loading>
              <RefreshCw class="size-4.5 animate-spin motion-reduce:animate-none" />
            </template>
            <RefreshCw class="size-4.5" />
          </BaseIconButton>
        </template>
      </IconHintPopover>
    </div>
  </div>
</template>
