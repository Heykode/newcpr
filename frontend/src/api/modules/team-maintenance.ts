import type { RequestOptions } from '../request'
import type { ReloginNewAccountForm } from './relogin'
import request from '../request'

export type TeamAction = 'refresh' | 'scan_seats' | 'invite' | 'request_join' | 'kick' | 'leave' | 'merge_personal' | 'workspace_merge' | 'auto_merge' | 'auto_merge_remove'
export type TeamStatus = 'queued' | 'running' | 'succeeded' | 'failed' | 'uncertain' | 'cancelled' | 'waiting'
export interface TeamMember { id: string, email: string, name: string, role: string, seatType: string, active: boolean, reclaimableSeatType: string | null, joinedAt?: string | null, deactivatedAt?: string | null }
export interface TeamSnapshot {
  workspaceId: string
  name: string
  planType: string | null
  expiresAt?: string | null
  checkedAt: string
  members: TeamMember[]
  heldMembers?: TeamMember[] | null
  membersUnavailable?: boolean
  invitationsUnavailable?: boolean
  invitations: { id: string, email: string, status: string, seatType: string }[]
  seats: { seatType: string, paid: number | null, held: number | null, available: number | null, used: number | null }[]
  seatsError: string | null
}
export interface TeamEvent { step: string, status: TeamStatus, message: string, at: string, elapsedMs: number }
export interface TeamItem { entryId: string | null, sourceWorkspaceId?: string, email: string, step: string, status: TeamStatus, message: string, poolAccountId: string | null, updatedAt: string, events?: TeamEvent[] }
export interface TeamBatch { id: string, action: TeamAction, workspaceId: string, seatType: string, status: TeamStatus, items: TeamItem[], enroll: boolean, createdAt: string, timing?: TeamTiming }
export interface TeamView {
  recovery?: { tasks: import('./team-desk').RecoveryTask[] }
  mother: boolean
  proxyId?: string | null
  snapshotError?: string | null
  summary?: (Pick<TeamSnapshot, 'workspaceId' | 'checkedAt' | 'seats' | 'expiresAt'> & { memberCount: number | null, planType?: string | null }) | null
  snapshot: TeamSnapshot | null
  batch: TeamBatch | null
  history: TeamBatch[]
}
export interface TeamTarget { entryId?: string, revision?: number, memberId?: string, email?: string, sourceWorkspaceId?: string }
export interface TeamTiming { intervalSeconds: number, retryCount: number, retrySeconds: number, stopOnFailure?: boolean, afterInvite?: number, afterAccept?: number, afterMerge?: number }
export interface TeamCommand { id: string, revision: number, action: TeamAction, workspaceId: string, seatType: string, targets: TeamTarget[], newAccount?: ReloginNewAccountForm, timing?: TeamTiming, confirm?: 'maintain_team' | 'start_workspace_merge' | 'confirm_auto_merge' | 'confirm_auto_merge_and_remove' | 'confirm_personal_batch' }
export function getTeamDetail(id: string, options: RequestOptions = {}) {
  return request<TeamView>({ url: '/api/admin/team-maintenance/detail', method: 'POST', data: { id }, ...options })
}
export function registerTeamMother(id: string, revision: number, mother: boolean, proxyId?: string) {
  return request<void>({ url: '/api/admin/team-maintenance/register', method: 'POST', data: { id, revision, mother, proxyId } })
}
export function startTeamTask(data: TeamCommand) {
  return request<void>({ url: '/api/admin/team-maintenance/start', method: 'POST', data })
}
export function controlTeamTask(id: string, revision: number, resume: boolean, removeAfterMerge?: string) {
  return request<void>({ url: '/api/admin/team-maintenance/control', method: 'POST', data: { id, revision, resume, removeAfterMerge } })
}
