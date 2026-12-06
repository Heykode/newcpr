<script setup lang="ts">
import BaseTablePagination from '@/components/base/BaseTable/BaseTablePagination.vue'

defineProps<{ currentPage: number, pageSize: number, total: number, pageSizes?: number[] }>()
const emit = defineEmits<{ currentChange: [page: number], sizeChange: [size: number] }>()
</script>

<template>
  <BaseTablePagination :pagination="{ currentPage, pageSize, total, pageSizes }" :loading="false" @page-change="emit('currentChange', $event)" @page-size-change="emit('sizeChange', $event)" />
</template>
