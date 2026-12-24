import type { Ref } from 'vue'
import type { getAccounts } from '@/api'

import { ref, shallowReactive } from 'vue'
import { usePageSelection } from '@/composables/usePageSelection'

type AccountRow = Awaited<ReturnType<typeof getAccounts>>['items'][number]

export function useAccountsTable(
  accounts: Ref<AccountRow[]>,
  selectedIds = ref<Set<string>>(new Set()),
) {
  const selection = usePageSelection(accounts, selectedIds)
  const expandedRowKeys = shallowReactive<string[]>([])

  function toggleExpanded(accountId: string) {
    const index = expandedRowKeys.indexOf(accountId)
    if (index === -1)
      expandedRowKeys.push(accountId)
    else
      expandedRowKeys.splice(index, 1)
  }

  return {
    ...selection,
    expandedRowKeys,
    toggleExpanded,
  }
}
