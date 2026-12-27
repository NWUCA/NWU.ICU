import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { RouterView, type Router } from 'vue-router'
const mocks = vi.hoisted(() => ({ check: vi.fn() }))
vi.mock('@/lib/logins', () => ({ checkLoginStatus: mocks.check }))
vi.mock('@/lib/pageMetadata', () => ({ setPageMetadata: vi.fn() }))
vi.mock('@/views/upload/ResourceUpload.vue', () => ({ default: { render: () => h('p', 'upload page') } }))
vi.mock('@/views/message/PMLayout.vue', () => ({ default: { render: () => h('p', 'inbox') } }))
vi.mock('@/views/user/Login.vue', () => ({ default: { render: () => h('p', 'login page') } }))
vi.mock('@/views/Home.vue', () => ({ default: { render: () => h('p', 'home page') } }))
let app: App | undefined
let router: Router
let container: HTMLDivElement
beforeEach(async () => {
  vi.resetModules(); mocks.check.mockReset()
  vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
  window.history.replaceState({}, '', '/')
  router = (await import('./Router')).default
  container = document.createElement('div'); document.body.append(container)
})
afterEach(() => { app?.unmount(); app = undefined; router.options.history.destroy(); container.remove(); vi.restoreAllMocks() })
describe('authentication navigation recovery', () => {
  it('loads the preview document with its own frame policy after login', async () => {
    await router.push('/login')
    const replace = vi.fn()
    vi.stubGlobal('window', { history: window.history, scrollTo: window.scrollTo, location: { replace } })
    try {
      await router.replace('/disk/book%20one.pdf?preview=1')
      expect(replace).toHaveBeenCalledWith('/disk/book%20one.pdf?preview=1')
      expect(router.currentRoute.value.name).toBe('login')
    } finally { vi.unstubAllGlobals() }
  })
  it('keeps the requested destination on connection failure and retries without a login detour', async () => {
    mocks.check.mockRejectedValueOnce(new Error('offline')).mockResolvedValue(true)
    await router.push('/message?source=course#draft')
    app = createApp(RouterView).use(router); app.mount(container); await nextTick()
    expect(router.currentRoute.value.name).toBe('connectionError')
    expect(router.currentRoute.value.query.redirect).toBe('/message?source=course#draft')
    container.querySelector<HTMLButtonElement>('[role="alert"] button')!.click()
    await vi.waitFor(() => expect(router.currentRoute.value.fullPath).toBe('/message?source=course#draft'))
    expect(mocks.check).toHaveBeenCalledTimes(2)
  })
  it('allows visitors to contribute without a login check', async () => {
    mocks.check.mockResolvedValue(false)
    await router.push('/upload')
    expect(router.currentRoute.value.name).toBe('resourceUpload')
    expect(mocks.check).not.toHaveBeenCalled()
    await router.push('/message')
    expect(router.currentRoute.value.name).toBe('login')
    expect(router.currentRoute.value.query.redirect).toBe('/message')
  })
})
