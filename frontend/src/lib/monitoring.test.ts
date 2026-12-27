import { IDBFactory } from 'fake-indexeddb'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter, type Router } from 'vue-router'
import { initializeMonitoring } from './monitoring'
import { startDirectoryRender } from './pagePerformance'
import type { MonitorEvent } from '@/types/api/monitorEvents'

let app: App
let router: Router
const fetchMock = vi.fn()
const container = document.createElement('div')
const response = (status: number) => new Response('{}', { status, headers: { 'Retry-After': '60' } })

async function mount(sampled = false) {
  router = createRouter({
    history: createMemoryHistory(),
    routes: [{ path: '/:path(.*)*', component: { render: () => null } }],
  })
  router.beforeEach(to => to.path !== '/cancelled')
  await router.push('/')
  app = createApp({
    props: { modelValue: String },
    render() {
      return h('button', { onClick: () => {
        const error = new TypeError(this.modelValue)
        error.stack = 'TypeError: ' + location.origin + '/assets/private-secretsX.js:2:3\n    at sensitive (' + location.origin + '/assets/secret-A1b2c3_d.js:10:75)'
        throw error
      } })
    },
  }, { modelValue: 'secret password' }).use(router)
  const random = vi.spyOn(Math, 'random').mockReturnValueOnce(sampled ? 0 : 0.9)
  const recordLoad = initializeMonitoring(app, router)
  random.mockRestore()
  app.mount(container)
  recordLoad?.()
}

function click() {
  container.querySelector('button')!.click()
}

async function sent(index = 0): Promise<MonitorEvent[]> {
  await vi.waitFor(() => expect(fetchMock.mock.calls.length).toBeGreaterThan(index), { timeout: 3000 })
  return JSON.parse(fetchMock.mock.calls[index][1].body).events
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
  vi.stubGlobal('indexedDB', new IDBFactory())
  vi.stubGlobal('fetch', fetchMock.mockReset().mockImplementation(async () => response(200)))
  vi.spyOn(console, 'error').mockImplementation(() => {})
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  vi.spyOn(navigator, 'userAgent', 'get').mockReturnValue('secret Chrome/128.0.1.1 Edg/134.0')
  document.cookie = 'csrftoken=test; path=/'
})

afterEach(() => {
  app.unmount()
  history.replaceState({}, '', '/')
  vi.useRealTimers()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('private frontend monitoring', () => {
  it('captures Vue errors, window errors and rejected promises without props, paths or messages', async () => {
    history.replaceState({}, '', '/disk/secret.pdf?q=secret#secret')
    document.cookie = 'csrftoken=; Max-Age=0; path=/'
    fetchMock.mockImplementationOnce(async () => {
      document.cookie = 'csrftoken=fresh; path=/'
      return response(200)
    })
    await mount()
    click()
    window.dispatchEvent(new ErrorEvent('error', {
      filename: 'https://secret.invalid/assets/secret-12345678.js', lineno: 3, colno: 42,
      error: Object.assign(new Error('secret'), { name: 'secret' }),
    }))
    window.dispatchEvent(Object.assign(new Event('unhandledrejection'), { reason: 'secret' }))
    expect(fetchMock).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(5000)
    const events = await sent(1)
    expect(fetchMock.mock.calls[0]).toEqual(['/api/user/csrf/', expect.objectContaining({ referrerPolicy: 'origin' })])
    expect(fetchMock.mock.calls[1]).toEqual(['/api/monitoring/', expect.objectContaining({
      method: 'POST', referrerPolicy: 'origin', credentials: 'same-origin', redirect: 'error',
      headers: { 'X-CSRFToken': 'fresh', 'Content-Type': 'application/json' },
    })])
    expect(events).toMatchObject([
      { kind: 'error', error_type: 'TypeError', chunk: 'A1b2c3_d', line: 10, col: 75 },
      { kind: 'error', error_type: 'Error', chunk: 'unknown', line: 0, col: 0 },
      { kind: 'error', error_type: 'UnhandledRejection' },
    ])
    expect(events.every(e => e.browser === 'Edge/134' && e.page === '/disk')).toBe(true)
    expect(JSON.stringify(events)).not.toContain('secret')
  })

  it('counts a router failure once across handlers, preserving independent and later failures', async () => {
    await mount()
    const clock = vi.spyOn(performance, 'now').mockReturnValue(100)
    const error = new TypeError('chunk load failed')
    const reject = (reason: unknown) => window.dispatchEvent(Object.assign(new Event('unhandledrejection'), { reason }))
    router.beforeEach(() => { throw error })
    await expect(router.push('/forget')).rejects.toBe(error)
    reject(error)
    window.dispatchEvent(new ErrorEvent('error', { error }))
    reject(new TypeError(error.message))
    clock.mockReturnValue(2000)
    reject(error)
    await vi.advanceTimersByTimeAsync(5000)
    const events = await sent()
    expect(events).toHaveLength(3)
    expect(new Set(events.map(event => event.id)).size).toBe(3)
  })

  it('samples first render, successful SPA navigation and current directory timings only', async () => {
    await mount(true)
    await router.push('/review/course/123')
    await nextTick()
    await router.replace('/review/course/123?q=secret#secret')
    await router.push('/cancelled')
    const stale = startDirectoryRender()
    await router.push('/disk/secret')
    await nextTick()
    stale('api')
    const clock = vi.spyOn(performance, 'now').mockReturnValue(125)
    const finish = startDirectoryRender()
    clock.mockReturnValue(198)
    finish('bootstrap')
    history.replaceState({}, '', '/MANAGE/uploads')
    click()
    await router.push('/Manage')
    startDirectoryRender()('api')
    history.replaceState({}, '', '/')
    await vi.advanceTimersByTimeAsync(5000)
    expect(await sent()).toMatchObject([
      { kind: 'load', ms: expect.any(Number) },
      { kind: 'route', ms: expect.any(Number) },
      { kind: 'route', ms: expect.any(Number) },
      { kind: 'directory', ms: 73 },
    ])
  })

  it('never starts on management pages and handles unreadable exceptions', async () => {
    history.replaceState({}, '', '/manage')
    await mount(true)
    startDirectoryRender()('bootstrap')
    window.dispatchEvent(Object.assign(new Event('unhandledrejection'), { reason: 'ignored' }))
    await vi.advanceTimersByTimeAsync(5000)
    expect(fetchMock).not.toHaveBeenCalled()
    app.unmount()
    history.replaceState({}, '', '/')
    await mount()
    const bad = Object.defineProperty(new Error(), 'name', { get() { throw new Error('secret') } })
    window.dispatchEvent(Object.assign(new Event('unhandledrejection'), { reason: bad }))
    click()
    await vi.advanceTimersByTimeAsync(5000)
    expect(await sent()).toHaveLength(1)
  })
})

it('limits error storms to 20 events per minute even when storage is disabled', async () => {
  vi.stubGlobal('indexedDB', undefined)
  await mount()
  for (let i = 0; i < 25; i++) click()
  await vi.advanceTimersByTimeAsync(5000)
  expect(await sent()).toHaveLength(20)
  await vi.advanceTimersByTimeAsync(60_000)
  click()
  await vi.advanceTimersByTimeAsync(5000)
  expect(await sent(1)).toHaveLength(1)
})
