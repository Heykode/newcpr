import type { RequestOptions } from '../request'
import request from '../request'

export interface GoogleProfileSummary {
  id: string
  email: string
  revision: number
  notes: string
  inPool: boolean
  createdAt: string
  updatedAt: string
}

export interface GoogleProfileMaterial {
  id: string
  email: string
  revision: number
  password: string
  mfaSecret: string
  notes: string
}

export interface GoogleProfileTotp { code: string, serverTime: number, expiresAt: number }

const base = '/api/admin/google-profiles'
export function getGoogleProfiles(options: RequestOptions = {}) {
  return request<GoogleProfileSummary[]>({ url: base, method: 'GET', ...options })
}
export function importGoogleProfiles(text: string, replaceExisting: boolean, options: RequestOptions = {}) {
  return request<{ imported: number, replaced: number, skipped: number }>({ url: `${base}/import`, method: 'POST', data: { text, replaceExisting }, ...options })
}
export function getGoogleProfileMaterial(id: string, options: RequestOptions = {}) {
  return request<GoogleProfileMaterial>({ url: `${base}/material`, method: 'POST', data: { id }, ...options })
}
export function getGoogleProfileTotp(id: string, options: RequestOptions = {}) {
  return request<GoogleProfileTotp>({ url: `${base}/totp`, method: 'POST', data: { id }, ...options })
}
export function updateGoogleProfile(data: Omit<GoogleProfileMaterial, 'email'>, options: RequestOptions = {}) {
  return request<void>({ url: `${base}/update`, method: 'POST', data, ...options })
}
export function deleteGoogleProfile(id: string, revision: number, options: RequestOptions = {}) {
  return request<void>({ url: `${base}/delete`, method: 'POST', data: { id, revision }, ...options })
}
