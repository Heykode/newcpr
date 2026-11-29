/** 账号名称、邮箱与稳定标识依次回退；与账号管理展示保持同一顺序。 */
export function accountIdentityLabel(account: { id: string | number, email?: string | null, name?: string | null, accountId?: string | null }): string {
  return account.name?.trim() || account.email?.trim() || account.accountId || String(account.id)
}
