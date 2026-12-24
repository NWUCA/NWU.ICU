import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import RootApp from '@/App.vue'
import Settings from './Settings.vue'
import PasswordSettings from '@/components/settings/PasswordSettings.vue'
import ProfileSettings from '@/components/settings/ProfileSettings.vue'
import ResourceUpload from '@/views/upload/ResourceUpload.vue'
import { api } from '@/lib/requests'
import { useUser } from '@/lib/useUser'

vi.mock('@/components/NavBar.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/common/CaptchaChallenge.vue', () => ({ default: { render: () => null } }))
vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn() } }))

const profile = {
  id: 1,
  uuid: '00000000-0000-0000-0000-000000000001',
  username: 'campus_user',
  nickname: '西大学生',
  email: 'student@example.test',
  bio: '',
  avatar: '',
  has_avatar: false,
  college_email: '',
  verified: false,
  is_me: true,
  is_staff: false,
  date_joined: '2026-01-01T00:00:00Z',
  unread: { unread: { user: 0, system: 0, like: 0, reply: 0 }, total: 0 },
}

let app: App | undefined
let host: HTMLDivElement
const flush = async () => {
  for (let index = 0; index < 15; index++) { await Promise.resolve(); await nextTick() }
}

beforeEach(() => {
  vi.clearAllMocks()
  vi.stubEnv('VITE_FRONTEND_COMMIT', 'unknown')
  vi.stubEnv('VITE_BACKEND_COMMIT', 'unknown')
  vi.stubEnv('VITE_FRONTEND_GITHUB_URL', '')
  vi.stubEnv('VITE_BACKEND_GITHUB_URL', '')
  host = document.createElement('div')
  document.body.append(host)
  useUser(false).login(profile)
  vi.mocked(api.get).mockImplementation(async ({ url }) => ({
    status: 200,
    content: url === '/api/user/profile/' ? profile : profile.unread,
  }) as never)
})

afterEach(() => {
  app?.unmount()
  app = undefined
  host.remove()
  useUser(false).logout()
  vi.unstubAllEnvs()
})

describe('settings notifications', () => {
  async function mountPage(path: string) {
    const router = createRouter({
      history: createMemoryHistory(),
      routes: [
        { path: '/', component: { render: () => h('p', '已返回主页') } },
        { path: '/user/me', component: { render: () => null } },
        { path: '/upload', name: 'resourceUpload', component: ResourceUpload },
        { path: '/user/settings', component: Settings, children: [
          { path: 'password', name: 'passwordSettings', component: PasswordSettings },
          { path: 'profile', name: 'profileSettings', component: ProfileSettings },
          { path: 'email', name: 'emailSettings', component: { render: () => null } },
          { path: 'private', name: 'privateSettings', component: { render: () => null } },
        ] },
      ],
    })
    await router.push(path)
    await router.isReady()
    app = createApp(RootApp).use(router)
    app.mount(host)
    await flush()
    return router
  }

  it('preserves same-user edits on focus but drops the draft after a different account logs in', async () => {
    await mountPage('/user/settings/profile')
    const nickname = () => host.querySelector<HTMLInputElement>('#profile-nickname')!
    const bio = () => host.querySelector<HTMLTextAreaElement>('#profile-bio')!
    nickname().value = '旧昵称'
    bio().value = '旧简介'
    for (const field of [nickname(), bio()]) field.dispatchEvent(new Event('input'))
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(nickname().value).toBe('旧昵称')
    expect(bio().value).toBe('旧简介')
    const oldForm = host.querySelector('form')!
    const bob = { ...profile, id: 2, username: 'bob', nickname: '新用户', bio: '新简介' }
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: bob } as never)
    window.dispatchEvent(new Event('focus'))
    await flush()
    expect(nickname().value).toBe(bob.nickname)
    expect(bio().value).toBe(bob.bio)
    oldForm.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    await flush()
    expect(api.post).not.toHaveBeenCalled()
  })

  it.each(['switch', 'guest', 'login'])('isolates pending file selections on %s', async mode => {
    let owner = mode === 'switch' ? 1 : 0
    if (!owner) useUser(false).logout()
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      const content = url === '/api/user/profile/' ? { ...profile, id: owner }
        : url === '/api/upload/config/' ? {
          anonymous: !owner, max_file_count: 20, max_file_size: 1024, allowed_extensions: ['.pdf'],
          quota: { limit: 1024, used: 0, remaining: owner ? 1024 : 0 },
        } : url === '/api/upload/request/' ? { upload_requests: [] }
          : url === '/api/upload/directories/' ? { path: '/', directories: [] } : profile.unread
      return { status: url === '/api/user/profile/' && !owner ? 401 : 200, content } as never
    })
    await mountPage('/upload')
    const input = host.querySelector<HTMLInputElement>('input[type="file"]')!
    Object.defineProperty(input, 'files', { value: [new File(['draft'], 'draft.pdf')] })
    input.dispatchEvent(new Event('change'))
    await flush()
    expect(host.textContent).toContain('draft.pdf')
    let finishDrop!: (file: File) => void
    const drop = new Event('drop', { bubbles: true, cancelable: true })
    Object.defineProperty(drop, 'dataTransfer', { value: { items: [{
      webkitGetAsEntry: () => ({
        name: 'pending.pdf', isFile: true, isDirectory: false,
        file: (callback: typeof finishDrop) => { finishDrop = callback },
      }),
    }] } })
    host.querySelector<HTMLElement>('[aria-label="选择要投稿的文件"]')!.dispatchEvent(drop)
    if (mode === 'login') {
      const link = host.querySelector<HTMLAnchorElement>('a[href*="/login"]')!
      link.addEventListener('click', event => event.preventDefault())
      link.click()
    }
    owner = 2
    window.dispatchEvent(new Event('focus'))
    await flush()
    finishDrop(new File(['pending'], 'pending.pdf'))
    await flush()
    expect(host.textContent).not.toContain('pending.pdf')
    expect(host.textContent?.includes('draft.pdf')).toBe(mode === 'login')
    expect(api.post).not.toHaveBeenCalled()
  })

  it('keeps the password success toast visible after signing out and leaving settings', async () => {
    const router = await mountPage('/user/settings/password')
    vi.mocked(api.post).mockResolvedValue({ status: 200, content: {}, errors: [] } as never)

    for (const [name, value] of Object.entries({
      old_password: 'OldPassword1',
      new_password: 'NewPassword2',
      confirm_password: 'NewPassword2',
    })) {
      const input = host.querySelector<HTMLInputElement>(`input[name="${name}"]`)!
      input.value = value
      input.dispatchEvent(new Event('input', { bubbles: true }))
    }
    const navigatedHome = new Promise<void>(resolve => {
      const removeGuard = router.afterEach(to => {
        if (to.path !== '/') return
        removeGuard()
        resolve()
      })
    })
    host.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    await navigatedHome
    await flush()

    expect(api.post).toHaveBeenCalledOnce()
    expect(useUser(false).isLoggedIn.value).toBe(false)
    expect(router.currentRoute.value.path).toBe('/')
    expect(host.textContent).toContain('已返回主页')
    const toast = [...document.body.querySelectorAll('[role="status"]')]
      .find(element => element.textContent?.includes('密码修改成功，请重新登录'))
    expect(toast).toBeDefined()
    expect(toast?.querySelector('button[aria-label="关闭通知"]')).not.toBeNull()
  })
})
