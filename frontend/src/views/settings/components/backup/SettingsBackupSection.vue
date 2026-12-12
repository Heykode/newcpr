<script setup lang="ts">
import { computed, ref, watch } from 'vue'

import { useBackupRecords } from '../../composables/useBackupRecords'
import { useBackupSettings } from '../../composables/useBackupSettings'
import BackupRecordsCard from './BackupRecordsCard.vue'
import BackupScheduleCard from './BackupScheduleCard.vue'
import BackupStorageCard from './BackupStorageCard.vue'
import R2GuideModal from './R2GuideModal.vue'

const props = defineProps<{
  active: boolean
}>()

const {
  loading: settingsLoading,
  savingStorage,
  testing,
  savingSchedule,
  loaded,
  hasChanges,
  verified,
  busy,
  storageDirty,
  secretConfigured,
  storage,
  schedule,
  load: loadSettings,
  saveStorage,
  runTest,
  saveSchedule,
} = useBackupSettings()

defineExpose({ hasChanges })

const {
  records,
  page,
  pageSize,
  total,
  loading: recordsLoading,
  error,
  activeBackup,
  creating,
  refreshing,
  deleting,
  deleteTarget,
  showDelete,
  downloadStates,
  load: loadRecords,
  refresh,
  changePage,
  changePageSize,
  create,
  downloadBackup,
  requestDelete,
  confirmDelete,
} = useBackupRecords(() => props.active)

const showR2Guide = ref(false)

const storageConfigured = computed(
  () =>
    Boolean(
      storage.endpoint.trim()
      && storage.region.trim()
      && storage.bucket.trim()
      && storage.accessKeyId.trim()
      && (secretConfigured.value || storage.secretAccessKey),
    ),
)

const storageReady = computed(
  () => loaded.value && storageConfigured.value && verified.value,
)

watch(
  () => props.active,
  async (isActive, _previous, onCleanup) => {
    if (!isActive)
      return
    let cancelled = false
    onCleanup(() => {
      cancelled = true
    })
    if (!loaded.value && !settingsLoading.value)
      await loadSettings()
    if (!cancelled)
      await loadRecords()
  },
  { immediate: true },
)
</script>

<template>
  <div class="grid w-full gap-5">
    <BackupStorageCard
      v-model:storage="storage"
      :loading="settingsLoading"
      :busy="busy"
      :saving="savingStorage"
      :testing="testing"
      :verified="verified"
      :storage-dirty="storageDirty"
      :secret-configured="secretConfigured"
      @save="saveStorage()"
      @test="runTest()"
      @open-r2-guide="showR2Guide = true"
    />

    <BackupScheduleCard
      v-model:schedule="schedule"
      :loading="settingsLoading"
      :busy="busy"
      :saving="savingSchedule"
      :storage-ready="storageReady"
      @save="saveSchedule()"
    />

    <BackupRecordsCard
      v-model:delete-open="showDelete"
      :records="records"
      :page="page"
      :page-size="pageSize"
      :total="total"
      :loading="recordsLoading"
      :error="error"
      :active-backup="activeBackup"
      :creating="creating"
      :refreshing="refreshing"
      :deleting="deleting"
      :delete-target="deleteTarget"
      :download-states="downloadStates"
      @page-change="changePage($event)"
      @page-size-change="changePageSize($event)"
      @create="create()"
      @refresh="refresh()"
      @download="downloadBackup($event)"
      @request-delete="requestDelete($event)"
      @confirm-delete="confirmDelete()"
    />

    <R2GuideModal v-model="showR2Guide" />
  </div>
</template>
