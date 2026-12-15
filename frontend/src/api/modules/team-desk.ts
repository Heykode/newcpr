import type { TeamBatch, TeamSnapshot } from './team-maintenance'
import request from '../request'

export interface ContactGroup { id: string, name: string, revision: number }
export interface WorkspaceReport extends Pick<TeamSnapshot, 'workspaceId' | 'checkedAt' | 'seats' | 'expiresAt' | 'planType'> { visits: number, costUsd: string | null }
export interface ReportSummary extends Pick<TeamSnapshot, 'workspaceId' | 'checkedAt' | 'seats' | 'expiresAt' | 'seatsError'> { entryId: string }
export interface MemberVisit { email: string, joinedAt: string | null, observedAt: string, leftAt: string | null, teams: number }
export type ReviewState = 'waiting' | 'paused' | 'review' | 'confirmed' | 'cancelled'
export type ReviewAction = 'pause' | 'resume' | 'cancel' | 'recheck' | 'confirm'
export interface SeatReview { id: string, email: string, memberId: string, seatType: string, state: ReviewState, checkedAt: string, events: { at: string, state: ReviewState }[], revision: number }
export interface ActiveReview extends Pick<SeatReview, 'id' | 'email' | 'memberId' | 'revision' | 'state'> { entryId: string, workspaceId: string, motherEmail: string }
export type NumberState = 'pending' | 'verified' | 'failed' | 'disabled'
export type NumberChange = { type: 'bind', entry: string } | { type: NumberState | 'unbind' | 'delete' }
export interface NumberHistory { entryId: string | null, state: NumberState, at: string }
export interface NumberRecord { id: string, number: string, entryId: string | null, state: NumberState, revision: number, updatedAt: string }
export type MailState = 'unchecked' | 'ok' | 'failed' | 'changed' | 'denied'
export interface Mailbox { mailbox: string, checkedAt: string | null, state: MailState, more: boolean, count: number, unread: number, revision: number, kind: 'imap' | 'pickup', host?: string, user?: string }
export type MailboxSettings = { host: string, user: string, password: string } | { pickup_url: string }
export interface MailSyncJob { id: string, state: 'queued' | 'running' | 'stopping' | 'stopped' | 'succeeded', mailboxes: string[], results: Record<string, MailResult> }
export interface MailSummary { id: string, mailbox: string, subject: string, sender: string, category: string, receivedAt: string, read: boolean }
export interface MailResult { state: MailState, added: number, skipped: number, pending: boolean }
export interface RecoverySettings { joinMethod: 'mother_invite' | 'child_request', removeMethod: 'mother_kick' | 'child_leave', dwellMinutes: number, operationIntervalSeconds: number, nextIntervalSeconds: number, concurrency: number }
export type RecoveryControl = 'pause' | 'resume' | 'retry' | 'cancel' | 'mother_kick' | 'child_leave' | 'delete'
export interface RecoveryTask {
  id: string
  workspaceId: string
  email: string
  memberId: string
  status: 'queued' | 'running' | 'waiting' | 'paused' | 'failed' | 'succeeded' | 'cancelled' | 'manual_done'
  step: 'prepare' | 'prepare_exit' | 'prepare_manual_exit' | 'inspect' | 'join' | 'confirm' | 'verify_join' | 'dwell' | 'switch' | 'remove' | 'verify_release' | 'cooldown' | 'manual_remove' | 'manual_cooldown' | 'done'
  message: string
  dueAt: string | null
  nextAt: string
  events: { at: string, step: string, message: string }[]
}
export interface RecoveryRow { motherId: string, motherEmail: string, revision: number, task: RecoveryTask }

interface DeskOperations {
  recovery_tasks: [{ id?: string, workspaceId?: string, offset: number, active: boolean }, RecoveryRow[]]
  recovery_events: [{ id: string, taskId: string, offset: number }, RecoveryTask['events']]
  recovery_settings: [{ id: string }, { revision: number, settings: RecoverySettings }]
  save_recovery_settings: [{ id: string, revision: number, settings: RecoverySettings }, void]
  save_mailbox: [{ mailbox: string, revision: number, settings: MailboxSettings | null }, void]
  start_mail_sync: [{ mailboxes: string[], older: boolean }, { id: string }]
  mail_sync: [object, MailSyncJob | null]
  stop_mail_sync: [{ id: string }, void]
  start_recovery: [{ id: string, revision: number, workspaceId: string, memberIds: string[], settings: RecoverySettings, confirm: 'recover_seats' }, void]
  control_recovery: [{ id: string, revision: number, taskId: string, operation: RecoveryControl }, void]
  control_recoveries: [{ id: string, revision: number, taskIds: string[], operation: RecoveryControl }, void]
  groups: [object, ContactGroup[]]
  set_group: [{ revisions: Record<string, number>, name: string }, void]
  reports: [{ id: string }, WorkspaceReport[]]
  report_index: [object, ReportSummary[]]
  visits: [{ id: string, workspaceId: string, search: string, offset: number }, MemberVisit[]]
  archive: [{ id: string, search?: string, before?: string }, { items: TeamBatch[], more: boolean }]
  recoveries: [{ id: string, workspaceId: string, offset: number, active: boolean }, SeatReview[]]
  active_reviews: [object, ActiveReview[]]
  review_seat: [{ id: string, workspaceId: string, memberId: string, checkedAt: string }, void]
  control_review: [{ id: string, revision: number, operation: ReviewAction }, ReviewState]
  numbers: [object, NumberRecord[]]
  register_number: [{ number: string, entryId?: string }, void]
  update_number: [{ id: string, revision: number, operation: NumberChange }, void]
  number_history: [{ id: string, offset: number }, NumberHistory[]]
  mailboxes: [object, Mailbox[]]
  fetch_mail: [{ mailbox: string, older: boolean }, MailResult]
  inbox: [{ mailbox?: string, category?: string, search: string, offset: number, unread: boolean }, MailSummary[]]
  read_mail: [{ id: string }, { body: string }]
  delete_mail: [{ ids: string[] }, void]
}

export function teamDesk<K extends keyof DeskOperations>(action: K, data: DeskOperations[K][0], signal?: AbortSignal) {
  return request<DeskOperations[K][1]>({
    url: '/api/admin/team-maintenance/desk',
    method: 'POST',
    data: { action, ...data },
    silent: true,
    timeout: 32000,
    signal,
  })
}
