import type { MethodMap } from './base'

export type Measurement =
  | { kind: 'error'; error_type: string; chunk: string; line: number; col: number }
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
