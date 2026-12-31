import type { RequestOptions } from '../request'
import request from '../request'

export interface QueueCounts {
  inFlight: number | null
  waiting: number | null
}

interface QueueSnapshot {
  accounts: { accountId: string, ordinary: QueueCounts, reserved: QueueCounts }[]
  clientKeys: (QueueCounts & { clientKeyId: string })[]
}

export function getQueues(data: { accountIds?: string[], clientKeyIds?: string[] }, options: RequestOptions = {}) {
  return request<QueueSnapshot>({ url: '/api/admin/queues', method: 'POST', data, ...options })
}
