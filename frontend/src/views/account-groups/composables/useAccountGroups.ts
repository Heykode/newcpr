import type { AccountGroup, AccountGroupPermissions, AccountModelAccess, GroupFastMode } from '@/api'
import { watchDebounced } from '@vueuse/core'
import { computed, onMounted, ref, shallowRef, watch } from 'vue'

import {
  createAccountGroup,
  deleteAccountGroup,
  disableAccountGroup,
  enableAccountGroup,
  getAccountGroups,
  getApiKeyOptions,
  updateAccountGroup,
} from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'
import { useIdSet } from '@/composables/useIdSet'
import { usePagedQuery } from '@/composables/usePagedQuery'
import { errorMessage } from '@/utils/async'
import { normalizeRgbaHexColor } from '@/utils/color'
import { formatDateTime } from '@/utils/date'
import { accountModelAccessError } from '@/views/accounts/utils/modelAccess'
import { DEFAULT_ACCOUNT_GROUP_COLOR } from '../constants'

const permissionKeys = ['allowImageGeneration', 'allowSubagents', 'allowSound', 'allowVideoUnderstanding', 'allowLive', 'allowTranscription'] as const

export interface AccountGroupFormValue extends AccountGroupPermissions {
  modelAccess: AccountModelAccess | undefined
  fastMode: GroupFastMode
  name: string
  description: string
  color: string
  disableFast: boolean
}

export function useAccountGroups() {
  const searchQuery = shallowRef('')
  const showFormModal = shallowRef(false)
  const showDeleteModal = shallowRef(false)
  const showBatchDeleteModal = shallowRef(false)
  const showDisableModal = shallowRef(false)
  const selectedIds = ref<Set<string>>(new Set())
  const editingGroup = shallowRef<AccountGroup | null>(null)
  const pendingDeleteGroup = shallowRef<AccountGroup | null>(null)
  const pendingDisableGroup = shallowRef<AccountGroup | null>(null)
  const referencedKeyNames = shallowRef<string[]>([])
  const repeatedKeyCursor = shallowRef(false)
  const form = ref<AccountGroupFormValue>(emptyForm())
  const savingAction = useAsyncAction()
  const deletingAction = useAsyncAction()
  const batchDeletingAction = useAsyncAction()
  const disablingAction = useAsyncAction()
  const updatingStatusGroups = useIdSet<string>()

  const query = usePagedQuery({
    tableId: 'groups',
    initialPageSize: 20,
    load: ({ page, pageSize }, options) =>
      getAccountGroups({
        page,
        pageSize,
        search: searchQuery.value.trim() || undefined,
      }, options),
  })

  const groups = computed(() => query.items.value.map(group => ({
    ...group,
    allowImageGeneration: group.allowImageGeneration ?? true,
    fastMode: group.fastMode ?? (group.disableFast ? 'disabled' : 'default'),
    updatedAtDisplay: formatDateTime(group.updatedAt),
  })))
  const pagination = computed(() => ({
    currentPage: query.page.value,
    pageSize: query.pageSize.value,
    total: query.total.value,
  }))
  const saving = savingAction.loading
  const deleting = deletingAction.loading
  const batchDeleting = batchDeletingAction.loading
  const deletingCount = shallowRef(0)
  watch([showBatchDeleteModal, batchDeleting, () => selectedIds.value.size], ([open, busy, count]) => {
    if (open && !busy)
      deletingCount.value = count
  }, { flush: 'sync' })
  const disabling = disablingAction.loading
  const updatingStatusGroupIds = updatingStatusGroups.ids
  watch([showDisableModal, pendingDisableGroup], ([open, group], _, onCleanup) => {
    referencedKeyNames.value = []
    repeatedKeyCursor.value = false
    if (!open || !group?.clientKeyCount)
      return
    const controller = new AbortController()
    onCleanup(() => controller.abort())
    void loadReferenceKeys(group.id, controller.signal)
  }, { flush: 'sync' })

  async function loadReferenceKeys(groupId: string, signal: AbortSignal) {
    const names: string[] = []
    const seen = new Set<string>()
    let cursor: string | undefined
    try {
      do {
        const result = await getApiKeyOptions({ groupId, limit: 200, cursor }, { silent: true, signal })
        if (signal.aborted)
          return
        for (const key of result.items)
          names.push(key.name || key.prefix)
        cursor = result.nextCursor || undefined
        if (cursor && seen.has(cursor)) {
          repeatedKeyCursor.value = true
          return
        }
        if (cursor)
          seen.add(cursor)
      } while (cursor)
      referencedKeyNames.value = names
    }
    catch {
      // The group's authoritative count stays visible if a page fails.
    }
  }

  function openCreate() {
    editingGroup.value = null
    form.value = emptyForm()
    showFormModal.value = true
  }

  function openEdit(group: AccountGroup) {
    editingGroup.value = group
    form.value = {
      fastMode: group.fastMode ?? (group.disableFast ? 'disabled' : 'default'),
      allowImageGeneration: group.allowImageGeneration ?? true,
      allowSubagents: group.allowSubagents ?? true,
      allowSound: group.allowSound ?? true,
      allowVideoUnderstanding: group.allowVideoUnderstanding ?? true,
      allowLive: group.allowLive ?? true,
      allowTranscription: group.allowTranscription ?? true,
      modelAccess: group.modelAccess && { ...group.modelAccess, models: [...group.modelAccess.models] },
      name: group.name,
      description: group.description ?? '',
      color: group.color,
      disableFast: group.disableFast,
    }
    showFormModal.value = true
  }

  async function save() {
    if (saving.value)
      return
    const name = form.value.name.trim()
    if (!name) {
      toast.warning('请输入分组名称')
      return
    }
    const color = normalizeRgbaHexColor(form.value.color)
    if (!color) {
      toast.warning('请选择有效的分组颜色')
      return
    }

    const modelError = accountModelAccessError(form.value.modelAccess)
    if (modelError) {
      toast.warning(modelError)
      return
    }
    await savingAction.run(async () => {
      const updating = Boolean(editingGroup.value)
      const description = form.value.description.trim() || null
      const fastMode = form.value.fastMode
      const changed: Partial<AccountGroupPermissions> = {}
      for (const key of permissionKeys) {
        if (!editingGroup.value || form.value[key] !== (editingGroup.value[key] ?? true))
          changed[key] = form.value[key]
      }
      if (editingGroup.value) {
        await updateAccountGroup({ id: editingGroup.value.id, name, description, color, fastMode, modelAccess: form.value.modelAccess, ...changed })
      }
      else {
        await createAccountGroup({
          fastMode,
          ...changed,
          modelAccess: form.value.modelAccess,
          name,
          description,
          color,
          disableFast: fastMode === 'disabled',
        })
      }
      showFormModal.value = false
      await query.execute()
      toast.success(updating ? '分组已更新' : '分组已创建')
    })
  }

  function requestToggle(group: AccountGroup) {
    if (group.enabled) {
      pendingDisableGroup.value = group
      showDisableModal.value = true
      return
    }
    void toggleStatus(group)
  }

  async function confirmDisable() {
    const group = pendingDisableGroup.value
    if (!group)
      return
    await disablingAction.run(async () => {
      await disableAccountGroup({ id: group.id })
      showDisableModal.value = false
      await query.execute()
      toast.success('分组已禁用')
    })
  }

  async function toggleStatus(group: AccountGroup) {
    await updatingStatusGroups.run(group.id, async () => {
      try {
        const mutation = group.enabled ? disableAccountGroup : enableAccountGroup
        await mutation({ id: group.id })
        await query.execute()
        toast.success(group.enabled ? '分组已禁用' : '分组已启用')
      }
      catch {}
    })
  }

  function requestDelete(group: AccountGroup) {
    pendingDeleteGroup.value = group
    showDeleteModal.value = true
  }

  async function confirmDelete() {
    const group = pendingDeleteGroup.value
    if (!group || deleting.value)
      return
    await deletingAction.run(async () => {
      await deleteAccountGroup({ id: group.id })
      const remaining = new Set(selectedIds.value)
      remaining.delete(group.id)
      selectedIds.value = remaining
      showDeleteModal.value = false
      await query.execute()
      toast.success('分组已删除')
    }, { onError: () => void query.execute() })
  }

  async function confirmBatchDelete() {
    if (batchDeleting.value || selectedIds.value.size === 0)
      return

    let deletedCount = 0
    await batchDeletingAction.run(async () => {
      const failures: unknown[] = []
      for (const groupId of [...selectedIds.value]) {
        try {
          await deleteAccountGroup({ id: groupId }, { silent: true })
          deletedCount += 1
          const remaining = new Set(selectedIds.value)
          remaining.delete(groupId)
          selectedIds.value = remaining
        }
        catch (error: unknown) {
          failures.push(error)
        }
      }

      if (failures.length > 0)
        throw failures[0]

      await query.execute()
      showBatchDeleteModal.value = false
      toast.success(`已删除 ${deletedCount} 个分组`)
    }, {
      errorText: false,
      onError: (error) => {
        void query.execute().catch(() => undefined)
        toast.error(
          deletedCount > 0
            ? `已删除 ${deletedCount} 个分组，其余未删除：${errorMessage(error, '操作失败')}`
            : errorMessage(error, '批量删除失败'),
        )
      },
    })
  }

  function handlePageChange(page: number) {
    void query.execute({ page })
  }

  function handlePageSizeChange(pageSize: number) {
    void query.execute({ page: 1, pageSize })
  }

  watchDebounced(searchQuery, () => {
    void query.reloadFromStart()
  }, { debounce: 250 })
  function clearForm() {
    if (!showFormModal.value) {
      editingGroup.value = null
      form.value = emptyForm()
    }
  }

  onMounted(() => {
    void query.execute()
  })

  return {
    deletingCount,
    groups,
    loading: query.loading,
    pagination,
    searchQuery,
    showFormModal,
    clearForm,
    showDeleteModal,
    showBatchDeleteModal,
    showDisableModal,
    selectedIds,
    editingGroup,
    pendingDeleteGroup,
    pendingDisableGroup,
    form,
    saving,
    deleting,
    batchDeleting,
    disabling,
    updatingStatusGroupIds,
    referencedKeyNames,
    repeatedKeyCursor,
    openCreate,
    openEdit,
    save,
    requestToggle,
    confirmDisable,
    requestDelete,
    confirmDelete,
    confirmBatchDelete,
    handlePageChange,
    handlePageSizeChange,
  }
}

function emptyForm(): AccountGroupFormValue {
  return { name: '', description: '', color: DEFAULT_ACCOUNT_GROUP_COLOR, fastMode: 'default', disableFast: false, allowImageGeneration: true, allowSubagents: true, allowSound: true, allowVideoUnderstanding: true, allowLive: true, allowTranscription: true, modelAccess: { mode: 'all', models: [] } }
}
