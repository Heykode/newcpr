interface AccountIdentity {
  id: string | number
  customName?: string | null
  name?: string | null
  email?: string | null
  accountId?: string | null
}

export function accountIdentityLabel(account: AccountIdentity): string {
  return account.customName?.trim() || account.name?.trim() || account.email?.trim() || account.accountId?.trim() || String(account.id)
}
