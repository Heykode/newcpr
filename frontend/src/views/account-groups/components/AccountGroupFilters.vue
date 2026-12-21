<script setup lang="ts">
import { Plus, Search, Trash2, X } from '@lucide/vue'
import BaseButton from '@/components/base/BaseButton.vue'

import BaseInput from '@/components/base/BaseInput.vue'
import BaseMenuItem from '@/components/base/BaseMenuItem.vue'
import BatchActionMenu from '@/components/BatchActionMenu.vue'
import { t } from '@/i18n'

defineProps<{
  batchDeleting: boolean
  selectedCount: number
}>()
const emit = defineEmits<{
  create: []
  deleteSelected: []
  clearSelected: []
}>()
const search = defineModel<string>('search', { required: true })
</script>

<template>
  <div class="flex w-full flex-col gap-3 sm:flex-row sm:flex-wrap sm:items-center">
    <BaseInput
      v-model="search"
      class="min-w-0 sm:w-80 sm:flex-none"
      :aria-label="t('groups.filters.searchAccountGroup')"
      :placeholder="t('groups.filters.searchGroupName')"
    >
      <template #prefix>
        <Search class="size-4.5 text-cp-text-tertiary" />
      </template>
    </BaseInput>
    <div class="flex max-w-full shrink-0 flex-wrap items-center justify-end gap-2 sm:ml-auto">
      <BatchActionMenu :count="selectedCount" :loading="batchDeleting">
        <BaseMenuItem :disabled="batchDeleting" @click="emit('clearSelected')">
          <template #icon>
            <X class="size-4" />
          </template>
          {{ t('common.batch.clear') }}
        </BaseMenuItem>
        <BaseMenuItem tone="destructive" :disabled="batchDeleting" @click="emit('deleteSelected')">
          <template #icon>
            <Trash2 class="size-4" />
          </template>
          {{ t('common.batch.delete') }}
        </BaseMenuItem>
      </BatchActionMenu>
      <BaseButton variant="primary" @click="emit('create')">
        <template #icon>
          <Plus class="size-4" />
        </template>
        {{ t('groups.filters.createGroup') }}
      </BaseButton>
    </div>
  </div>
</template>
