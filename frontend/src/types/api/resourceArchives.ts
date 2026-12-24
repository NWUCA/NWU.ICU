import { MethodMap } from './base'
import type { ErrorFactory } from './errors'

export interface ArchiveConfig { max_files: number; max_bytes: number }
type Errors = ErrorFactory<string>[]
export type ArchiveConfigAPI = { endpoint: '/api/resources/archives/config/'; method: MethodMap.GET; response: ArchiveConfig; errors: Errors }
