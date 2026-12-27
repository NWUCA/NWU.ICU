import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, type App, type Component } from 'vue'
import type { Router } from 'vue-router'

const profileUrl = '/api/user/profile/'
const unreadUrl = '/api/message/unread/'
const profile = (id: number) => Response.json({ contents: { id, username: 'tester', nickname: 'Tester' } })
const fetch = vi.fn(async (url: string) => {
  if (url === profileUrl) return profile(1)
  if (url === unreadUrl) return Response.json({ contents: { unread: { user: 0, reply: 0, like: 0, system: 0 }, total: 0 } })
  throw new Error(url)
})
const requests = (path: string) => fetch.mock.calls.filter(([url]) => url === path).length
let app: App | undefined
let Root: Component
let router: Router
let host: HTMLDivElement

beforeEach(async () => {
  vi.resetModules()
  vi.stubEnv('VITE_FRONTEND_COMMIT', 'unknown')
  vi.stubEnv('VITE_BACKEND_COMMIT', 'unknown')
  vi.stubGlobal('fetch', fetch)
  vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
  vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
  host = document.createElement('div')
  document.body.append(host)
  // The first run transforms the real app and route graph under full-suite load.
  // Keep this allowance local to setup, not the request or assertion timeouts.
  const [routes, root] = await Promise.all([import('./Router'), import('@/App.vue')])
  router = routes.default
  Root = root.default
}, 30_000)

afterEach(() => {
  app?.unmount()
  app = undefined
  router.options.history.destroy()
  host.remove()
  window.history.replaceState({}, '', '/')
  vi.unstubAllEnvs()
  vi.unstubAllGlobals()
  vi.restoreAllMocks()
  fetch.mockClear()
})

describe('protected page startup', () => {
  it.each(['/message', '/user/settings'])('shares a profile across the guard and first mount of %s', async path => {
    await router.push(path)
    app = createApp(Root).use(router)
    await router.isReady()
    app.mount(host)
    await vi.waitFor(() => expect(requests(unreadUrl)).toBe(1))
    expect(router.currentRoute.value.path).toBe(path)
    expect(requests(profileUrl)).toBe(1)

    const { useUser } = await import('@/lib/useUser')
    const user = useUser(false)
    expect(user.userInfo.value?.id).toBe(1)
    fetch.mockResolvedValueOnce(profile(2))
    window.dispatchEvent(new Event('focus'))
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.waitFor(() => expect(user.userInfo.value?.id).toBe(2))
    expect(requests(profileUrl)).toBe(2)
  })

  it('rechecks after a logout between route resolution and mounting', async () => {
    await router.push('/message')
    const { useUser } = await import('@/lib/useUser')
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
