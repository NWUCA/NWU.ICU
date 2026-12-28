import type { MethodMap } from './base'

export type ErrorContext = {
  source: 'router' | 'vue' | 'window' | 'rejection' | 'preload'
  category: 'module' | 'style' | 'preload' | 'resize' | 'analytics' | 'other_script' | 'runtime'
  mounted: boolean
  target_page?: string
  asset?: string
}

export type Measurement =
  | { kind: 'error'; error_type: string; chunk: string; line: number; col: number; context?: ErrorContext }
  | { kind: 'load' | 'route' | 'directory'; ms: number }

export type MonitorEvent = Measurement & {
  id: string
  at: number
  release: string
  page: string
  browser: string
}

export type APIMonitorEvents = {
  endpoint: '/api/monitoring/'
  method: MethodMap.POST
  query: { events: MonitorEvent[] }
  response: { accepted: number }
}
