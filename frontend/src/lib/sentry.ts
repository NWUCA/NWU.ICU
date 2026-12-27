import {
  browserTracingIntegration, getActiveSpan, getRootSpan, init, setMeasurement, spanToJSON,
  startBrowserTracingNavigationSpan, type Event,
} from '@sentry/vue'
import { nextTick, type App } from 'vue'
import type { RouteLocationNormalized } from 'vue-router'
import { isManagementPath } from './managementRoute'
import { observeDirectoryRender } from './pagePerformance'
import { redactSensitiveUrl } from './security'

function redactSentryEvent<T extends Event>(event: T): T {
  if (event.request?.url) event.request.url = redactSensitiveUrl(event.request.url)
  if (event.transaction) event.transaction = redactSensitiveUrl(event.transaction)
  for (const breadcrumb of event.breadcrumbs ?? []) {
    if (typeof breadcrumb.data?.url === 'string') {
      breadcrumb.data.url = redactSensitiveUrl(breadcrumb.data.url)
    }
  }
  for (const span of event.spans ?? []) {
    if (typeof span.description === 'string') span.description = redactSensitiveUrl(span.description)
    if (typeof span.data?.url === 'string') span.data.url = redactSensitiveUrl(span.data.url)
  }
  return event
}

// Never use a resolved route, file path, search term or DOM selector as a label.
function pageGroup(path: string) {
  if (path === '/') return '/'
  const section = /^\/(review\/(?:course|teacher|timeline)|user\/settings|user|login|message|disk|upload|guestbook|announcements|blog|home|about)(?:[/?#]|$)/.exec(path)
  return section ? '/' + section[1] : '/other'
}

function performanceData(data: Record<string, unknown>) {
  return Object.fromEntries(Object.entries(data).filter(([, value]) => typeof value === 'number' || typeof value === 'boolean'))
}

function redactPerformanceSpan(span: NonNullable<Event['spans']>[number]) {
  // INP is a standalone span, so beforeSendTransaction alone cannot sanitize it.
  span.description = span.op || 'browser'
  if (span.data) {
    const { transaction } = span.data
    span.data = performanceData(span.data)
    if (typeof transaction === 'string') span.data.transaction = pageGroup(transaction)
  }
  return span
}

export function initializeSentry(app: App, dsn: string) {
  if (!dsn || isManagementPath(window.location.pathname)) return
  const client = init({
    app,
    dsn,
    integrations: [browserTracingIntegration({
      // Keep native Web Vitals and pageload. Only successful route changes
      // should start navigations, not each search box history.replaceState.
      instrumentNavigation: false,
      beforeStartSpan: options => ({ ...options, name: pageGroup(options.name) }),
    })],
    tracesSampleRate: 0.1,
    tracePropagationTargets: [window.location.host, /^\/api\//],
    beforeSend: redactSentryEvent,
    beforeSendSpan: redactPerformanceSpan,
    beforeSendTransaction(event) {
      if (isManagementPath(window.location.pathname)) return null
      event.transaction = pageGroup(event.transaction || '')
      delete event.request
      delete event.breadcrumbs
      const trace = event.contexts?.trace
      if (trace?.data) trace.data = performanceData(trace.data)
      return event
    },
  })
  if (!client) return

  // Standalone spans also have a sampling header built before beforeSendSpan.
  const removeSampling = client.on('createDsc', context => {
    if (context.transaction) context.transaction = pageGroup(context.transaction)
  })
  const router = app.config.globalProperties.$router
  const starts = new WeakMap<RouteLocationNormalized, number>()
  const removeStart = router.beforeEach((to, from) => {
    if (document.hidden || !from.matched.length || to.path === from.path || isManagementPath(to.path) || isManagementPath(from.path)) return
    starts.set(to, performance.now())
  })
  const removeFinish = router.afterEach((to, _from, failure) => {
    const start = starts.get(to)
    if (failure || start === undefined || document.hidden || isManagementPath(window.location.pathname)) return
    const span = startBrowserTracingNavigationSpan(client, {
      name: pageGroup(to.path),
      startTime: (performance.timeOrigin + start) / 1000,
      attributes: { 'sentry.source': 'route' },
    })
    if (!span?.isRecording()) return
    void nextTick(() => {
      if (router.currentRoute.value === to && span.isRecording() && !document.hidden) {
        setMeasurement('route_dom_ready', performance.now() - start, 'millisecond', span)
      }
    })
  })
  const removeTiming = observeDirectoryRender(() => {
    if (isManagementPath(window.location.pathname)) return
    const active = getActiveSpan()
    if (!active) return
    const root = getRootSpan(active)
    if (!root.isRecording() || !['pageload', 'navigation'].includes(spanToJSON(root).op || '')) return
    return (source, elapsed) => {
      if (!root.isRecording() || isManagementPath(window.location.pathname)) return
      const name = source === 'bootstrap' ? 'directory_dom_bootstrap' : 'directory_dom_api'
      setMeasurement(name, elapsed, 'millisecond', root)
    }
  })
  app.onUnmount(() => { removeStart(); removeFinish(); removeTiming(); removeSampling() })
}
