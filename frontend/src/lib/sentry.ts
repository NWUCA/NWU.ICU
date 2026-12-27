import { browserTracingIntegration, init, type Event } from '@sentry/vue'
import type { App } from 'vue'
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

export function initializeSentry(app: App, dsn: string) {
  init({
    app,
    dsn,
    integrations: [browserTracingIntegration()],
    tracesSampleRate: 0.1,
    tracePropagationTargets: [window.location.host, /^\/api\//],
    beforeSend: redactSentryEvent,
    beforeSendTransaction: redactSentryEvent,
  })
}
