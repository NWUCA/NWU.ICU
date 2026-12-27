import { nextTick, type App } from 'vue'
import type { Router, RouteLocationNormalized } from 'vue-router'
import type { Measurement } from '@/types/api/monitorEvents'
import { isManagementPath } from './managementRoute'
import { monitoringQueue } from './monitoringQueue'
import { observeDirectoryRender } from './pagePerformance'

const commit = import.meta.env.VITE_FRONTEND_COMMIT
const release = /^[\da-f]{7,40}$/.test(commit) ? commit : 'unknown'
const errorTypes = new Set([
  'TypeError', 'SyntaxError', 'ReferenceError', 'RangeError', 'URIError', 'EvalError', 'AggregateError',
  'DOMException', 'AbortError', 'TimeoutError', 'NetworkError', 'SecurityError', 'NotAllowedError',
  'QuotaExceededError', 'ChunkLoadError', 'UnhandledRejection',
])

function pageGroup(path: string) {
  if (path === '/') return '/'
  const section = /^\/(review\/(?:course|teacher|timeline)|user\/settings|user|login|message|disk|upload|guestbook|announcements|blog|home|about)(?:\/|$)/.exec(path)
  return section ? '/' + section[1] : '/other'
}

function browserFamily(ua: string) {
  const match = /(Edg)\/(\d{1,3})\b/.exec(ua) ?? /(Firefox|Chrome|Version)\/(\d{1,3})\b/.exec(ua)
  if (!match) return 'Other'
  const name = match[1] === 'Edg' ? 'Edge' : match[1] === 'Version' ? 'Safari' : match[1]
  return name + '/' + match[2]
}

// Extract only the local build hash and coordinates. Raw stack traces, error
// messages, props and route parameters can contain user input and credentials.
function coordinates(error: unknown, event?: ErrorEvent) {
  const frames = error instanceof Error ? error.stack?.slice(0, 4096).split('\n').filter(
    line => /^\s+at /.test(line) || /^[^\s@]*@https?:\/\//.test(line),
  ) ?? [] : []
  if (event) frames.unshift([event.filename, event.lineno, event.colno].join(':'))
  for (const frame of frames) {
    const asset = frame.split(location.origin + '/assets/')[1]
    const match = asset && /^[\w.-]+-([\w-]{8})\.js:(\d+):(\d+)\)?$/.exec(asset)
    if (match && +match[2] <= 10_000_000 && +match[3] <= 10_000_000) {
      return { chunk: match[1], line: +match[2], col: +match[3] }
    }
  }
  return { chunk: 'unknown', line: 0, col: 0 }
}

export function initializeMonitoring(app: App, router: Router) {
  if (isManagementPath(location.pathname)) return
  const browser = browserFamily(navigator.userAgent)
  const queue = monitoringQueue()
  let reset = 0
  let errors = 0
  let timings = 0
  function record(data: Measurement) {
    if (isManagementPath(location.pathname)) return
    const at = Date.now()
    if (at >= reset) {
      reset = at + 60_000
      errors = timings = 0
    }
    if ((data.kind === 'error' ? ++errors : ++timings) > 20) return
    try {
      void queue.push({ ...data, at, id: crypto.randomUUID(), browser, release, page: pageGroup(location.pathname) })
    } catch { /* Diagnostics must never throw into the app. */ }
  }

  // A navigation failure can also reach Vue and the browser as a rejected
  // promise. Match the same object across handlers only, never a stack/message.
  type Source = 'router' | 'vue' | 'window' | 'rejection'
  const seen = new WeakMap<object, { at: number; source: Source }>()
  function capture(reason: unknown, source: Source, event?: ErrorEvent) {
    try {
      if (reason !== null && typeof reason === 'object') {
        const at = performance.now()
        const last = seen.get(reason)
        if (last && last.source !== source && at - last.at < 1000) return
        seen.set(reason, { at, source })
      }
      const fallback = source === 'rejection' ? 'UnhandledRejection' : 'Error'
      const name = reason instanceof Error ? reason.name : fallback
      const error_type = errorTypes.has(name) ? name : fallback
      record({ kind: 'error', error_type, ...coordinates(reason, event) })
    } catch { /* A rejection may itself have throwing getters. */ }
  }
  const onError = (event: ErrorEvent) => capture(event.error, 'window', event)
  const onReject = (event: PromiseRejectionEvent) => capture(event.reason, 'rejection')
  window.addEventListener('error', onError)
  window.addEventListener('unhandledrejection', onReject)
  const removeRouterError = router.onError(error => capture(error, 'router'))
  const previous = app.config.errorHandler
  app.config.errorHandler = (error, vm, info) => {
    capture(error, 'vue')
    if (previous) previous(error, vm, info)
    else console.error(error)
  }
  app.onUnmount(() => {
    app.config.errorHandler = previous
    removeRouterError()
    window.removeEventListener('error', onError)
    window.removeEventListener('unhandledrejection', onReject)
    queue.stop()
  })

  if (Math.random() >= 0.1) return
  function measure(kind: 'load' | 'route' | 'directory', elapsed: number) {
    if (!document.hidden && elapsed >= 0 && elapsed <= 600_000) record({ kind, ms: Math.round(elapsed) })
  }
  const starts = new WeakMap<RouteLocationNormalized, number>()
  const removeStart = router.beforeEach((to, from) => {
    if (document.hidden || !from.matched.length || to.path === from.path || isManagementPath(to.path)) return
    starts.set(to, performance.now())
  })
  const removeFinish = router.afterEach((to, _from, failure) => {
    const start = starts.get(to)
    if (failure || start === undefined) return
    void nextTick(() => {
      if (router.currentRoute.value === to) measure('route', performance.now() - start)
    })
  })
  const removeDirectory = observeDirectoryRender(() => {
    const page = router.currentRoute.value
    return (_, elapsed) => {
      if (router.currentRoute.value === page) measure('directory', elapsed)
    }
  })
  app.onUnmount(() => { removeStart(); removeFinish(); removeDirectory() })
  return () => measure('load', performance.now())
}
