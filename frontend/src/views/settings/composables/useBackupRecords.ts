import type { BackupRecord, BackupStatus } from '@/api'

import type { PagedQueryExecution } from '@/composables/usePagedQuery'
import { useDocumentVisibility, useTimeoutPoll } from '@vueuse/core'
import { computed, shallowRef, watch } from 'vue'
import {
  createBackup,
  deleteBackup,
  getBackupDownloadUrl,
  getBackupRecords,
} from '@/api'
import { ApiError } from '@/api/request'
import { toast } from '@/components/base/BaseToast'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { errorMessage } from '@/utils/async'

const ACTIVE_STATUSES: BackupStatus[] = ['queued', 'dumping', 'uploading']
const POLL_INTERVAL_MS = 2000

export function useBackupRecords(isTabActive: () => boolean) {
  const creating = shallowRef(false)
  const refreshing = shallowRef(false)
  const deleting = shallowRef(false)
  const deleteTarget = shallowRef<BackupRecord | null>(null)
  const showDelete = shallowRef(false)
  const downloadStates = shallowRef<Record<string, boolean>>({})

  const awaitingCreatedBackup = shallowRef(false)
  const paged = usePagedQuery({
    tableId: 'backups',
    initialPageSize: 10,
    load: ({ page, pageSize }, options) => getBackupRecords({ page, pageSize }, options),
    onSuccess(result) {
      if (result.page.page === 1)
        awaitingCreatedBackup.value = false
    },
  })
  const records = paged.items
  const activeBackup = computed(() =>
    awaitingCreatedBackup.value || records.value.some(record => ACTIVE_STATUSES.includes(record.status)),
  )
  // 删除由后台完成，但不占用备份任务名额。
  const needsPolling = computed(() => activeBackup.value || records.value.some(record => record.status === 'deleting'))
  const visibility = useDocumentVisibility()
  const poll = useTimeoutPoll(() => load({ silent: true }), POLL_INTERVAL_MS, { immediate: false })
  watch(
    () => isTabActive() && visibility.value === 'visible' && needsPolling.value
      && !paged.loading.value && !refreshing.value && !creating.value && !deleting.value,
    (enabled) => {
      if (enabled)
        poll.resume()
      else
        poll.pause()
    },
  )

  async function load(options: Pick<PagedQueryExecution, 'background' | 'silent'> = {}) {
    await paged.execute({ ...options, page: awaitingCreatedBackup.value ? 1 : undefined })
  }

  async function refresh(): Promise<void> {
    if (refreshing.value)
      return
    refreshing.value = true
    try {
      await load({ background: true })
    }
    finally {
      refreshing.value = false
    }
  }

  async function changePage(page: number): Promise<void> {
    await paged.execute({ page })
  }

  async function changePageSize(pageSize: number): Promise<void> {
    await paged.execute({ page: 1, pageSize })
  }

  async function create(): Promise<void> {
    if (creating.value || activeBackup.value)
      return
    creating.value = true
    try {
      await createBackup()
      awaitingCreatedBackup.value = true
      toast.success('备份任务已创建')
      await load({ silent: true })
    }
    catch {}
    finally {
      creating.value = false
    }
  }

  async function downloadBackup(record: BackupRecord): Promise<void> {
    if (downloadStates.value[record.id])
      return
    downloadStates.value = { ...downloadStates.value, [record.id]: true }
    try {
      const result = await getBackupDownloadUrl({ backupId: record.id })
      // 预签名 URL 带 S3 的 Content-Disposition，临时 anchor 触发浏览器下载即可。
      const link = document.createElement('a')
      link.href = result.url
      link.rel = 'noopener'
      document.body.appendChild(link)
      link.click()
      link.remove()
    }
    catch (cause) {
      if (!(cause instanceof ApiError))
        toast.error(errorMessage(cause, '下载备份失败'))
    }
    finally {
      downloadStates.value = { ...downloadStates.value, [record.id]: false }
    }
  }

  function requestDelete(record: BackupRecord): void {
    deleteTarget.value = record
    showDelete.value = true
  }

  async function confirmDelete(): Promise<void> {
    const target = deleteTarget.value
    if (!showDelete.value || !target || deleting.value)
      return
    deleting.value = true
    try {
      const updated = await deleteBackup({ backupId: target.id })
      records.value = records.value.map(record => record.id === updated.id ? updated : record)
      toast.success('已请求删除备份')
      await load({ silent: true })
    }
    catch {}
    finally {
      deleting.value = false
      showDelete.value = false
    }
  }

  return {
    records,
    page: paged.page,
    pageSize: paged.pageSize,
    total: paged.total,
    loading: paged.loading,
    error: paged.error,
    activeBackup,
    creating,
    refreshing,
    deleting,
    deleteTarget,
    showDelete,
    downloadStates,
    load,
    refresh,
    changePage,
    changePageSize,
    create,
    downloadBackup,
    requestDelete,
    confirmDelete,
  }
}
