import type { RequestOptions } from '../request'
import type { AccountModelAccess } from './accounts'
import request from '../request'

export interface AccountGroupRef {
  id: string
  name: string
  color: string
  enabled: boolean
}

export interface AccountGroupAccountSummary {
  available: number
  limited: number
  total: number
}

export interface AccountGroupCapacity {
  usedSlots: number | null
  totalSlots: number
}

export interface AccountGroupUsage {
  todayUsd: string
  retainedTotalUsd: string
}

export type GroupFastMode = 'default' | 'enabled' | 'disabled' | 'ultrafast'

export interface AccountGroupPermissions {
  allowImageGeneration: boolean
  allowSound: boolean
  allowVideoUnderstanding: boolean
  allowLive: boolean
  allowTranscription: boolean
  allowSubagents: boolean
}

export interface AccountGroup extends AccountGroupRef, AccountGroupPermissions {
  modelAccess: AccountModelAccess
  fastMode: GroupFastMode
  description: string | null
  disableFast: boolean
  memberCount: number
  providerCounts: Record<string, number>
  clientKeyCount: number
  accountSummary: AccountGroupAccountSummary
  capacity: AccountGroupCapacity
  usage: AccountGroupUsage
  createdAt: string
  updatedAt: string
}

export interface AccountGroupPageMeta {
  page: number
  pageSize: number
  total: number
  totalPages: number
}

export interface AccountGroupListResponse {
  items: AccountGroup[]
  page: AccountGroupPageMeta
  configRevision: number
}

export interface AccountGroupMutationResponse {
  id: string
  record: AccountGroup | null
  configRevision: number
}

interface AccountGroupListParams {
  page: number
  pageSize: number
  search?: string
  enabled?: boolean
}

interface AccountGroupCreateParam extends Partial<AccountGroupPermissions> {
  modelAccess?: AccountModelAccess
  fastMode: GroupFastMode
  name: string
  description: string | null
  color: string
  disableFast: boolean
}

interface AccountGroupUpdateParam extends Partial<AccountGroupPermissions> {
  modelAccess?: AccountModelAccess
  fastMode?: GroupFastMode
  id: string
  name: string
  description: string | null
  color: string
  disableFast?: boolean
}

interface AccountGroupIdParam {
  id: string
}

export function getAccountGroups(data: AccountGroupListParams, options: RequestOptions = {}) {
  return request<AccountGroupListResponse>({
    url: '/api/admin/account-groups',
    method: 'GET',
    params: data,
    ...options,
  })
}

export function createAccountGroup(data: AccountGroupCreateParam, options: RequestOptions = {}) {
  return request<AccountGroupMutationResponse>({
    url: '/api/admin/account-groups/create',
    method: 'POST',
    data,
    ...options,
  })
}

export function updateAccountGroup(data: AccountGroupUpdateParam, options: RequestOptions = {}) {
  return request<AccountGroupMutationResponse>({
    url: '/api/admin/account-groups/update',
    method: 'POST',
    data,
    ...options,
  })
}

export function enableAccountGroup(data: AccountGroupIdParam, options: RequestOptions = {}) {
  return request<AccountGroupMutationResponse>({
    url: '/api/admin/account-groups/enable',
    method: 'POST',
    data,
    ...options,
  })
}

export function disableAccountGroup(data: AccountGroupIdParam, options: RequestOptions = {}) {
  return request<AccountGroupMutationResponse>({
    url: '/api/admin/account-groups/disable',
    method: 'POST',
    data,
    ...options,
  })
}

export function deleteAccountGroup(data: AccountGroupIdParam, options: RequestOptions = {}) {
  return request<AccountGroupMutationResponse>({
    url: '/api/admin/account-groups/delete',
    method: 'POST',
    data,
    ...options,
  })
}

export function getAccountGroupModels(options: RequestOptions = {}) {
  return request<{ models: Array<{ id: string, label: string }> }>({
    url: '/api/admin/account-groups/models',
    method: 'GET',
    ...options,
  })
}
