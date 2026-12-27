import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter, type Router } from 'vue-router'
import { initializeSentry } from './sentry'
import { startDirectoryRender } from './pagePerformance'

const sdk = vi.hoisted(() => ({
  init: vi.fn().mockReturnValue({ on: vi.fn(() => () => {}) }),
  browserTracingIntegration: vi.fn(),
  startBrowserTracingNavigationSpan: vi.fn(),
  getActiveSpan: vi.fn(),
  getRootSpan: (span: unknown) => span,
  spanToJSON: (span: unknown) => span,
  setMeasurement: vi.fn(),
}))
vi.mock('@sentry/vue', () => sdk)
const dsn = 'https://example.test/1'
const span = { isRecording: vi.fn(), op: 'pageload' }
let app: App
let router: Router

beforeEach(async () => {
  const component = { render: () => null }
  router = createRouter({
    history: createMemoryHistory(),
    routes: [{ path: '/:path(.*)*', component }],
  })
  router.beforeEach(to => to.path !== '/cancelled')
  await router.push('/')
  app = createApp(component).use(router)
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  span.isRecording.mockReturnValue(true)
  sdk.startBrowserTracingNavigationSpan.mockReturnValue(span)
  sdk.getActiveSpan.mockReturnValue(span)
})

afterEach(() => {
  app.unmount()
  vi.restoreAllMocks()
  vi.clearAllMocks()
  window.history.replaceState({}, '', '/')
})

describe('sampled page performance', () => {
  it('does not collect on management pages or without a DSN', () => {
    initializeSentry(app, '')
    window.history.replaceState({}, '', '/manage/uploads')
    initializeSentry(app, dsn)
    app.mount(document.createElement('div'))
    startDirectoryRender()('api')
    expect(sdk.init).not.toHaveBeenCalled()
    expect(sdk.getActiveSpan).not.toHaveBeenCalled()
  })

  it('times only successful SPA path changes, excluding queries, fragments and management', async () => {
    initializeSentry(app, dsn)
    app.mount(document.createElement('div'))
    await router.push('/disk/private.pdf?q=secret')
    await nextTick()
    await router.replace('/disk/private.pdf?q=other#anchor')
    await router.push('/cancelled')
    await router.push('/manage/files')
    expect(sdk.startBrowserTracingNavigationSpan).toHaveBeenCalledExactlyOnceWith(sdk.init.mock.results[0].value, expect.objectContaining({ name: '/disk' }))
    expect(sdk.setMeasurement).toHaveBeenCalledExactlyOnceWith('route_dom_ready', expect.any(Number), 'millisecond', span)
  })

  it('only writes directory timings to the original live sampled page span', () => {
    initializeSentry(app, dsn)
    app.mount(document.createElement('div'))
    const clock = vi.spyOn(performance, 'now').mockReturnValue(125)
    const finish = startDirectoryRender()
    clock.mockReturnValue(198)
    finish('bootstrap')
    expect(sdk.setMeasurement).toHaveBeenCalledWith('directory_dom_bootstrap', 73, 'millisecond', span)
    startDirectoryRender()('api')
    expect(sdk.setMeasurement).toHaveBeenCalledWith('directory_dom_api', 0, 'millisecond', span)
    const late = startDirectoryRender()
    span.isRecording.mockReturnValue(false)
    late('api')
    startDirectoryRender()('api')
    sdk.getActiveSpan.mockReturnValue(undefined)
    startDirectoryRender()('api')
    expect(sdk.setMeasurement).toHaveBeenCalledTimes(2)
  })

  it('strips dynamic paths, queries, selectors and referrers from performance events and standalone INP spans', () => {
    initializeSentry(app, dsn)
    app.mount(document.createElement('div'))
    const tracing = sdk.browserTracingIntegration.mock.calls[0][0]
    expect(tracing.instrumentNavigation).toBe(false)
    expect(tracing.beforeStartSpan({ name: '/review/course/12345?secret' }).name).toBe('/review/course')
    expect(tracing.beforeStartSpan({ name: '/secret.pdf' }).name).toBe('/other')
    const options = sdk.init.mock.calls[0][0]
    const url = '/disk/secret.pdf?q=secret'
    const client = sdk.init.mock.results[0].value
    const header = { transaction: url }
    client.on.mock.calls[0][1](header)
    expect(header.transaction).toBe('/disk')
    const data = { url, 'lcp.element': 'img[title=secret]', 'lcp.url': url, 'http.response.status_code': 200 }
    const event = options.beforeSendTransaction({
      transaction: url, request: { url, headers: { Referer: url } }, breadcrumbs: [{ data }],
      contexts: { trace: { data } }, measurements: { lcp: { value: 125 } },
    })
    const inp = options.beforeSendSpan({
      description: 'button[aria-label=secret]', op: 'ui.interaction.click', data: { ...data, transaction: url },
    })
    expect(JSON.stringify([event, inp])).not.toContain('secret')
    expect(event.transaction).toBe('/disk')
    expect(inp.data.transaction).toBe('/disk')
    expect(event.measurements.lcp.value).toBe(125)
    expect(event.contexts.trace.data['http.response.status_code']).toBe(200)
    window.history.replaceState({}, '', '/manage')
    expect(options.beforeSendTransaction(event)).toBeNull()
  })
})
