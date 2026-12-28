import { MethodMap } from './base'
import type { ErrorFactory } from './errors'

export type APIResourceFileAuthorize = {
  endpoint: '/api/resources/file/authorize/'
  method: MethodMap.POST
  query: { path: string; inline?: boolean; revision?: string }
  response: { url: string; expires_in: number | null; gate_enabled: boolean }
  errors: ErrorFactory<'captcha' | 'path'>[]
}

export interface TransferGrant {
  path: string
  name: string
  size: number
  modified_at: string
  version: string
  url: string
  expires_in: number | null
  resume: string | null
  relay_min_bps?: number
  relay_failure_only?: boolean
  range_bytes?: number
  route?: 'r2' | 'relay' | 'local'
  stats_token?: string
  metric_reason?: TransferReason
}

export type TransferReason = 'slow' | 'stall' | 'connect_error' | 'interrupted'
export type TransferDiagnostic = 'refresh_failed' | 'part_failed' | 'handoff_timeout'
  | 'relay_connect_failed' | 'relay_interrupted' | 'local_write_failed'

export type TransferTrigger = {
  refresh?: true
  stats_token?: string
  reason?: TransferReason
  trigger_at?: number
  trigger_ms?: number
  window_bytes?: number
  window_ms?: number
}

export type TransferReport = {
  stats_token: string
  status: 'progress' | 'complete' | 'failed' | 'cancelled'
  reason: TransferReason | null
  diagnostics?: TransferDiagnostic[]
  direct_bytes: number
  relay_bytes: number
  direct_ms: number
  relay_ms: number
  range_start: number | null
  resume_at: number | null
}

export type APIResourceTransfer = {
  endpoint: '/api/resources/file/transfer/'
  method: MethodMap.POST
  query: { path: string; resume?: string; revision?: string; inline?: boolean; single?: true } & TransferTrigger
  response: TransferGrant
  errors: ErrorFactory<string>[]
}

export type APIResourceFileReport = {
  endpoint: '/api/resources/file/report/'
  method: MethodMap.POST
  query: TransferReport
  response: { accepted: boolean }
  errors: ErrorFactory<string>[]
}
