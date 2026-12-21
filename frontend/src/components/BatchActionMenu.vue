<script setup lang="ts">
import { MoreHorizontal } from '@lucide/vue'
import { useId } from 'vue'
import { t } from '@/i18n'
import BaseDropdown from './base/BaseDropdown/index.vue'
import BaseIconButton from './base/BaseIconButton.vue'

defineProps<{ count: number, loading?: boolean }>()
const descriptionId = useId()
</script>

<template>
  <div v-if="count" class="relative inline-flex shrink-0 items-center gap-0.5">
    <BaseDropdown placement="bottom-end" menu-class="w-max min-w-44 max-w-72 p-1.5">
      <template #trigger="{ trigger }">
        <BaseIconButton v-bind="trigger" variant="ghost" :label="t('common.batch.actions')" :aria-describedby="descriptionId" :loading="loading">
          <MoreHorizontal class="size-4.5" />
        </BaseIconButton>
      </template>
      <slot />
    </BaseDropdown>
    <span class="pointer-events-none -ml-2 self-start rounded-cp-sm bg-cp-primary-container px-1 text-cp-xs font-emphasis text-cp-primary-on-container tabular-nums" aria-hidden="true">{{ count }}</span>
    <span :id="descriptionId" class="sr-only" aria-live="polite">{{ t('common.batch.selected', { count }) }}</span>
  </div>
</template>
