import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, type App } from 'vue'
import { loadRouteLocation, START_LOCATION } from 'vue-router'
import Root from '@/App.vue'
import { useUser } from '@/lib/useUser'
import router from './Router'

// Resolve the real lazy views once during collection. This imports components
// without navigating, so guards, requests and mounting still run in each test.
const protectedPaths = ['/message', '/user/settings']
await Promise.all([...protectedPaths, '/user/settings/email', '/login', '/connection-error'].map(path => loadRouteLocation(router.resolve(path))))

const profileUrl = '/api/user/profile/'
const unreadUrl = '/api/message/unread/'
const profile = (id: number) => Response.json({ contents: { id, username: 'tester', nickname: 'Tester', email: `user${id}@example.com` } })
const fetch = vi.fn(async (url: string) => {
  if (url === profileUrl) return profile(1)
  if (url === unreadUrl) return Response.json({ contents: { unread: { user: 0, reply: 0, like: 0, system: 0 }, total: 0 } })
  throw new Error(url)
})
const requests = (path: string) => fetch.mock.calls.filter(([url]) => url === path).length
let app: App | undefined
let host: HTMLDivElement

beforeEach(() => {
  vi.stubEnv('VITE_FRONTEND_COMMIT', 'unknown')
  vi.stubEnv('VITE_BACKEND_COMMIT', 'unknown')
  vi.stubGlobal('fetch', fetch)
  vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  host = document.createElement('div')
  document.body.append(host)
})

afterEach(() => {
  app?.unmount()
  app = undefined
  // Redirect-only cases never install the router, so unmount cannot reset it.
  router.currentRoute.value = START_LOCATION
  router.options.history.replace('/')
  useUser(false).logout()
  host.remove()
  vi.unstubAllEnvs()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  fetch.mockClear()
})
afterAll(() => router.options.history.destroy())

describe('protected page startup', () => {
  it.each(protectedPaths)('shares a profile across the guard and first mount of %s', async path => {
    await router.push(path)
    app = createApp(Root).use(router)
    await router.isReady()
    app.mount(host)
    await vi.waitFor(() => expect(requests(unreadUrl)).toBe(1))
    expect(router.currentRoute.value.path).toBe(path)
    expect(host.querySelector(path === '/message' ? '[data-message-shell]' : 'nav[aria-label="用户设置"]')).not.toBeNull()
    expect(requests(profileUrl)).toBe(1)

    const user = useUser(false)
    expect(user.userInfo.value?.id).toBe(1)
    fetch.mockResolvedValueOnce(profile(2))
    window.dispatchEvent(new Event('focus'))
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.waitFor(() => expect(user.userInfo.value?.id).toBe(2))
    expect(requests(profileUrl)).toBe(2)
  })

  it.each(['focus', 'visibilitychange', 'account-changed'])('invalidates the guard profile on %s before first render', async event => {
    await router.push('/user/settings/email')
    expect(requests(profileUrl)).toBe(1)
    const user = useUser(false)
    let finish!: (response: Response) => void
    fetch.mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    const target = event === 'visibilitychange' ? document : window
    target.dispatchEvent(new Event(event))
    app = createApp(Root).use(router)
    app.mount(host)
    expect(requests(profileUrl)).toBe(2)
    expect(user.userInfo.value).toBeNull()
    expect(host.querySelector('input[type=email]')).toBeNull()
    finish(profile(2))
    await vi.waitFor(() => expect(host.querySelector<HTMLInputElement>('input[type=email]')?.value).toBe('user2@example.com'))
    expect(requests(profileUrl)).toBe(2)
  })

  it('rechecks after a logout between route resolution and mounting', async () => {
    await router.push('/message')
    const user = useUser(false)
    user.logout()
    fetch.mockResolvedValueOnce(new Response(null, { status: 401 }))
    app = createApp(Root).use(router)
    app.mount(host)
    await vi.waitFor(() => expect(user.isLoading.value).toBe(false))
    expect(requests(profileUrl)).toBe(2)
    expect(user.isLoggedIn.value).toBe(false)
    expect(host.querySelector('[data-message-shell]')).toBeNull()
  })

  it.each([
    [401, 'login'], [503, 'connectionError'], [200, 'connectionError'],
  ] as const)('handles HTTP %s without a valid profile and retries on the next navigation', async (status, destination) => {
    vi.spyOn(console, 'error').mockImplementation(() => {})
    fetch.mockResolvedValueOnce(Response.json({ contents: {} }, { status }))
    await router.push('/message?source=course#draft')
    expect(router.currentRoute.value.name).toBe(destination)
    expect(router.currentRoute.value.query.redirect).toBe('/message?source=course#draft')
    expect(requests(unreadUrl)).toBe(0)
    await router.push('/message')
    expect(router.currentRoute.value.name).toBe('message')
    expect(requests(profileUrl)).toBe(2)
  })
})
