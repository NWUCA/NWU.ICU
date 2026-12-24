import { MethodMap } from './base'
import type { ErrorFactory } from './errors'

export type APIResourceFileAuthorize = {
  endpoint: '/api/resources/file/authorize/'
  method: MethodMap.POST
  query: { path: string; inline?: boolean }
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
}

export type APIResourceTransfer = {
  endpoint: '/api/resources/file/transfer/'
  method: MethodMap.POST
  query: { path: string; resume?: string }
  response: TransferGrant
  errors: ErrorFactory<string>[]
}
