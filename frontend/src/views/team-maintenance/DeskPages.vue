<script setup lang="ts">
import { ChevronLeft, ChevronRight } from '@lucide/vue'
import BaseIconButton from '@/components/base/BaseIconButton.vue'

defineProps<{ page: number, more: boolean, loading: boolean }>()
defineEmits<{ change: [offset: number] }>()
</script>

<template>
  <div v-if="more || page > 1" class="flex items-center justify-end gap-2 text-cp-sm">
    <BaseIconButton label="上一页" :disabled="loading || page === 1" @click="$emit('change', (page - 2) * 50)">
      <ChevronLeft class="size-4" />
    </BaseIconButton>
    第 {{ page }} 页
    <BaseIconButton label="下一页" :disabled="loading || !more" @click="$emit('change', page * 50)">
      <ChevronRight class="size-4" />
    </BaseIconButton>
  </div>
</template>
