<script setup lang="ts">
import { Pencil, Plus, Search, Trash2, X } from '@lucide/vue'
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
  editSelected: []
  clearSelected: []
  create: []
  deleteSelected: []
}>()

const search = defineModel<string>('search', { required: true })
</script>

<template>
  <div
    class="flex w-full flex-wrap items-center gap-3"
    role="group"
    :aria-label="t('keys.filters.apiKeyFilteringAndOperations')"
  >
    <div class="min-w-32 flex-1 md:w-96 md:flex-none">
      <BaseInput v-model="search" placeholder="搜索名称、标签或 ID" class="w-full">
        <template #prefix>
          <Search class="size-4.5 text-cp-text-tertiary" />
        </template>
      </BaseInput>
    </div>

    <div class="ml-auto flex max-w-full flex-wrap items-center justify-end gap-2">
      <slot name="columns" />
      <BatchActionMenu :count="selectedCount" :loading="batchDeleting">
        <BaseMenuItem :disabled="batchDeleting || selectedCount > 1000" @click="emit('editSelected')">
          <template #icon>
            <Pencil class="size-4" />
          </template>
          {{ t('common.batch.edit') }}
        </BaseMenuItem>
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
        {{ t('keys.filters.createApiKey') }}
      </BaseButton>
    </div>
  </div>
</template>
