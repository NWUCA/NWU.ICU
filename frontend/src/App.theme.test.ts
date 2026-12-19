import { afterEach, describe, expect, it, vi } from 'vitest'
import { createApp, nextTick, type App as VueApp } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import App from './App.vue'
import { siteConfig } from '@/lib/siteConfig'

vi.mock('@/components/NavBar.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/common/CaptchaChallenge.vue', () => ({ default: { render: () => null } }))

let app: VueApp | undefined
let host: HTMLDivElement | undefined
const previousTheme = document.documentElement.getAttribute('data-ui-theme')

afterEach(() => {
  app?.unmount()
  app = undefined
  host?.remove()
  if (previousTheme === null) document.documentElement.removeAttribute('data-ui-theme')
  else document.documentElement.setAttribute('data-ui-theme', previousTheme)
  vi.unstubAllEnvs()
  siteConfig.frontend_repository_url = ''
  siteConfig.backend_repository_url = ''
})

describe('release links', () => {
  it('links a shared revision once and keeps different repository links separate', async () => {
    const sha = 'a'.repeat(40)
    vi.stubEnv('VITE_FRONTEND_COMMIT', sha)
    vi.stubEnv('VITE_BACKEND_COMMIT', sha)
    siteConfig.frontend_repository_url = 'https://example.org/site.git'
    siteConfig.backend_repository_url = 'https://example.org/site'
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [{ path: '/', component: { render: () => null } }],
    })
    await router.push('/')
    host = document.createElement('div')
    app = createApp(App).use(router)
    app.mount(host)
    expect(host.querySelectorAll('footer a')).toHaveLength(1)
    expect(host.querySelector('footer a')?.getAttribute('href')).toBe(`https://example.org/site/commit/${sha}`)
    expect(host.querySelector('footer a')?.textContent).toBe('版本 aaaaaaaa')
    siteConfig.backend_repository_url = 'https://example.org/other'
    await nextTick()
    expect(host.querySelectorAll('footer a')).toHaveLength(2)
  })
})

describe('application theme scope', () => {
  it('uses Shadcn surfaces while keeping management and public route scopes separate', async () => {
    vi.stubEnv('VITE_FRONTEND_COMMIT', 'unknown')
    vi.stubEnv('VITE_BACKEND_COMMIT', 'unknown')
    const component = { render: () => null }
    const router = createRouter({ history: createMemoryHistory(), routes: [
      { path: '/', component },
      { path: '/500', component },
      { path: '/manage/:section(uploads|announcements|files|notifications|reports|about)?', component, meta: { pageTitle: '管理员面板', isManagement: true } },
    ] })
    await router.push('/manage/files')
    host = document.createElement('div')
    document.body.append(host)
    app = createApp(App).use(router)
    app.mount(host)
    expect(document.documentElement.dataset.uiTheme).toBe('management')
    expect(host.querySelector('.management-shell.bg-zinc-50')).not.toBeNull()

    await router.push('/500')
    await nextTick()
    expect(document.documentElement.dataset.uiTheme).toBe('shadcn')
    expect(host.querySelector('.home-shell.bg-zinc-50')).not.toBeNull()

    await router.push('/manage/reports')
    await nextTick()
    expect(document.documentElement.dataset.uiTheme).toBe('management')
    await router.push('/')
    await nextTick()
    expect(document.documentElement.dataset.uiTheme).toBe('shadcn')
    app.unmount()
    app = undefined
    expect(document.documentElement.getAttribute('data-ui-theme')).toBe(previousTheme)
  })
})
