import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

const startup = vi.hoisted(() => ({
  siteConfig: { sentry_dsn: '' },
  isReady: vi.fn(),
  mount: vi.fn(),
  init: vi.fn(),
}))
vi.mock('@/App.vue', () => ({ default: {} }))
vi.mock('vue', async (importOriginal) => ({
  ...await importOriginal<typeof import('vue')>(),
  createApp: () => ({ use: vi.fn(), mount: startup.mount }),
}))
vi.mock('@/router/Router', () => ({ default: { isReady: startup.isReady } }))
vi.mock('@/lib/siteConfig', () => ({ siteConfig: startup.siteConfig }))
vi.mock('@/lib/siteStartup', () => ({ loadSiteConfigWithRetry: vi.fn() }))
vi.mock('@/lib/analytics', () => ({ initializeStatistics: vi.fn() }))

const sdk = { init: startup.init, browserTracingIntegration: () => 'browser-tracing' }
const loadSdk = vi.fn(async () => sdk)
const dsn = 'https://example.test/1'

beforeEach(() => {
  vi.resetModules()
  vi.stubEnv('PROD', true)
  startup.siteConfig.sentry_dsn = dsn
  vi.doMock('@sentry/vue', loadSdk)
})

afterEach(() => {
  vi.doUnmock('@sentry/vue')
  vi.unstubAllEnvs()
  vi.restoreAllMocks()
  vi.clearAllMocks()
  window.history.replaceState({}, '', '/')
})

describe('optional Sentry startup', () => {
  it.each([
    ['/', '', true],
    ['/', dsn, false],
    ['/manage', dsn, true],
    ['/manage/uploads', dsn, true],
  ] as const)('skips the SDK on %s with DSN "%s" and PROD=%s', async (path, value, prod) => {
    window.history.replaceState({}, '', path)
    startup.siteConfig.sentry_dsn = value
    vi.stubEnv('PROD', prod)
    await vi.importActual('./main.js')
    await vi.waitFor(() => expect(startup.mount).toHaveBeenCalledOnce())
    expect(loadSdk).not.toHaveBeenCalled()
  })

  it('prepares the route during SDK loading and installs both redaction hooks before mounting', async () => {
    let finish!: (value: typeof sdk) => void
    loadSdk.mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    await vi.importActual('./main.js')
    await vi.waitFor(() => expect(loadSdk).toHaveBeenCalledOnce())
    expect(startup.isReady).toHaveBeenCalledOnce()
    expect(startup.mount).not.toHaveBeenCalled()
    finish(sdk)
    await vi.waitFor(() => expect(startup.mount).toHaveBeenCalledOnce())
    expect(startup.init).toHaveBeenCalledBefore(startup.mount)
    const options = startup.init.mock.calls[0][0]
    expect(options).toMatchObject({
      app: { mount: startup.mount }, dsn, integrations: ['browser-tracing'],
      tracesSampleRate: 0.1, tracePropagationTargets: [window.location.host, /^\/api\//],
    })
    for (const hook of [options.beforeSend, options.beforeSendTransaction]) {
      const url = '/api/user/mail-reset/secret/?token=secret#token=secret'
      const event = { request: { url }, transaction: url, breadcrumbs: [{ data: { url } }], spans: [{ description: url, data: { url } }] }
      // The SDK processes transaction children before the root event.
      if (hook === options.beforeSendTransaction) event.spans = event.spans.map(options.beforeSendSpan)
      expect(hook(event)).toBe(event)
      expect(JSON.stringify(event)).not.toContain('secret')
    }
  })

  it.each(['load', 'init'])('continues mounting after SDK %s failure', async stage => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    if (stage === 'load') loadSdk.mockRejectedValueOnce(new Error('offline'))
    else startup.init.mockImplementationOnce(() => { throw new Error('invalid DSN') })
    await vi.importActual('./main.js')
    await vi.waitFor(() => expect(startup.mount).toHaveBeenCalledOnce())
    expect(warn).toHaveBeenCalledWith('Sentry 初始化失败。')
  })
})
