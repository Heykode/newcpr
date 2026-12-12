import { reactive, shallowRef } from 'vue'

import {
  deleteAdminApiKey,
  getAdminApiKeyStatus,
  regenerateAdminApiKey,
} from '@/api'
import { toast } from '@/components/base/BaseToast'
import { useAsyncAction } from '@/composables/useAsyncAction'

export function useAdminApiKey() {
  const loading = shallowRef(true)
  const showDeleteModal = shallowRef(false)
  const generatedKey = shallowRef('')
  const status = reactive({ exists: false })
  const regenerateAction = useAsyncAction()
  const removeAction = useAsyncAction()
  const regenerating = regenerateAction.loading
  const deleting = removeAction.loading

  async function loadStatus() {
    try {
      loading.value = true
      status.exists = (await getAdminApiKeyStatus()).exists
    }
    catch {}
    finally {
      loading.value = false
    }
  }

  async function regenerate() {
    if (regenerating.value || deleting.value)
      return

    await regenerateAction.run(
      async () => {
        generatedKey.value = (await regenerateAdminApiKey()).key
        status.exists = true
      },
    )
  }

  async function remove() {
    if (deleting.value || regenerating.value)
      return

    await removeAction.run(
      async () => {
        await deleteAdminApiKey()
        status.exists = false
        generatedKey.value = ''
        showDeleteModal.value = false
        toast.success('管理员 API Key 已删除')
      },
    )
  }

  return {
    loading,
    regenerating,
    deleting,
    showDeleteModal,
    generatedKey,
    status,
    regenerate,
    remove,
    loadStatus,
  }
}
