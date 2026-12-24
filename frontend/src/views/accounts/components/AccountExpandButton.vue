<script setup lang="ts">
import { ChevronRight } from '@lucide/vue'
import { computed } from 'vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'
import { t } from '@/i18n'

const props = defineProps<{
  accountId: string
  mobile?: boolean
  expandedIds: readonly string[]
}>()
const emit = defineEmits<{
  toggle: [accountId: string]
}>()

const expanded = computed(() => props.expandedIds.includes(props.accountId))
</script>

<template>
  <BaseIconButton
    size="sm"
    :class="mobile ? 'size-8!' : 'size-6!'"
    :aria-controls="mobile && expanded ? `account-details-${accountId}` : undefined"
    :label="expanded ? t('accounts.page.collapseStatistics') : t('accounts.page.expandStatistics')"
    :aria-expanded="expanded"
    @click.stop="emit('toggle', accountId)"
  >
    <ChevronRight class="size-4 transition-transform" :class="expanded && 'rotate-90'" />
  </BaseIconButton>
</template>
