import type { Ref } from 'vue'
import type { AccountRow } from '../constants'
import { shallowReactive, watch } from 'vue'
import { t } from '@/i18n'

// 跨页保留已勾选的行，当前页回读后替换快照，取消勾选即移除。
export function useSelectedAccounts(accounts: Ref<AccountRow[]>, selectedIds: Ref<Set<string>>) {
  const selectedAccountsById = shallowReactive(new Map<string, AccountRow>())
  watch(
    [accounts, selectedIds],
    ([rows, ids]) => {
      for (const row of rows) {
        if (ids.has(row.id))
          selectedAccountsById.set(row.id, row)
      }
      for (const id of selectedAccountsById.keys()) {
        if (!ids.has(id))
          selectedAccountsById.delete(id)
      }
    },
    { immediate: true, flush: 'sync' },
  )

  function getSelectedAccounts() {
    return [...selectedIds.value].map((id) => {
      const account = selectedAccountsById.get(id)
      if (!account)
        throw new Error(t('accounts.actions.staleAccount', { id }))
      return account
    })
  }

  return { selectedAccountsById, getSelectedAccounts }
}
