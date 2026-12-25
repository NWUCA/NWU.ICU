import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, defineComponent, h, nextTick, onMounted, onUnmounted, ref, type App, type Component } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import InBox from '@/components/message/InBox.vue'
import PMLayout from './PMLayout.vue'

type BooleanRef = { value: boolean }
type UserRef = { value: { id?: number; unread: { unread: { user: number; reply: number; like: number; system: number } } } }

const mocks = vi.hoisted(() => ({
  get: vi.fn(),
  post: vi.fn(),
  fetchUnreadCount: vi.fn(),
  userInfo: undefined as unknown as UserRef,
  isLoggedIn: undefined as unknown as BooleanRef,
  isLoading: undefined as unknown as BooleanRef,
}))

vi.mock('@/lib/requests', () => ({ api: { get: mocks.get, post: mocks.post } }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: vi.fn() }) }))
vi.mock('@/components/common/UserAvatar.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/tinyComponents/Time.vue', () => ({ default: { render: () => null } }))
vi.mock('@/lib/useUser', () => ({
  useUser: () => ({
    isLoggedIn: mocks.isLoggedIn,
    isLoading: mocks.isLoading,
    userInfo: mocks.userInfo,
    fetchUnreadCount: mocks.fetchUnreadCount,
  }),
}))

let app: App | undefined
let container: HTMLDivElement
let originalBodyOverflow: string

const mountLayout = async (path = '/message/inbox', content: Component = defineComponent({ render: () => null })) => {
  const router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/message/inbox', component: content },
    { path: '/message/:section', component: defineComponent({ render: () => null }) },
    { path: '/login', component: defineComponent({ render: () => null }) },
    { path: '/', component: defineComponent({ render: () => null }) },
  ] })
  await router.push(path)
  app = createApp(PMLayout).use(router)
  app.mount(container)
  await nextTick()
  return router
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.clearAllMocks()
  mocks.isLoggedIn = ref(true)
  mocks.isLoading = ref(false)
  mocks.userInfo = ref({ unread: { unread: { user: 0, reply: 0, like: 0, system: 0 } } })
  mocks.fetchUnreadCount.mockResolvedValue(undefined)
  container = document.createElement('div')
  document.body.append(container)
  originalBodyOverflow = document.body.style.overflow
})

afterEach(() => {
  app?.unmount()
  app = undefined
  container.remove()
  document.body.style.overflow = originalBodyOverflow
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('message layout authentication refresh', () => {
  it('remembers a private draft across inbox unmounts and invalidates pending sends on account change', async () => {
    const chatter = { id: 2, nickname: '周同学', avatar: '', uuid: '2', has_avatar: false }
    const chat = { conversation_id: 1, chatter, last_message: { id: 4, content: '上条消息', datetime: null }, unread_count: 0 }
    mocks.userInfo.value.id = 1
    mocks.get.mockImplementation(async ({ url }) => {
      if (url === '/api/user/profile/:id/') return { status: 200, content: chatter }
      if (url === '/api/message/user/') return { status: 200, data: { contents: { page: 1, max_page: 1, results: [chat] } } }
      return { status: 200, content: { results: [], first_unread_id: null, has_older: false, has_newer: false, last_read_message_id: 4 } }
    })
    const input = () => container.querySelector<HTMLInputElement>('[aria-label="消息内容"]')!
    const typeDraft = async (text: string) => {
      input().value = text
      input().dispatchEvent(new Event('input', { bubbles: true }))
      await nextTick()
    }
    const path = '/message/inbox?talkTo=2'
    const router = await mountLayout(path, InBox)
    await vi.advanceTimersByTimeAsync(0)
    await typeDraft('周四来南门吗')
    await router.push('/message/replies')
    expect(input()).toBeNull()
    await router.push('/message/inbox')
    await vi.advanceTimersByTimeAsync(0)
    const summary = container.querySelector('[aria-label="与周同学的对话"]')
    expect(summary?.textContent).toContain('[草稿]')
    expect(summary?.textContent).not.toContain('周四来南门吗')
    await router.push(path)
    await vi.advanceTimersByTimeAsync(0)
    mocks.userInfo.value = { ...mocks.userInfo.value }
    await nextTick()
    expect(input().value).toBe('周四来南门吗')

    let reject!: (error: Error) => void
    mocks.post.mockReturnValueOnce(new Promise((_, fail) => { reject = fail }))
    container.querySelector<HTMLButtonElement>('[aria-label="发送消息"]')!.click()
    await nextTick()
    await typeDraft('周五也可以')
    mocks.userInfo.value.id = 3
    await nextTick()
    expect(input().value).toBe('')
    expect(container.textContent).not.toContain('周四来南门吗')
    mocks.userInfo.value.id = 1
    await nextTick()
    await typeDraft('新的草稿')
    reject(new Error('old response'))
    await vi.advanceTimersByTimeAsync(0)
    expect(container.querySelector('[role="alert"]')).toBeNull()
    expect(input().value).toBe('新的草稿')
    mocks.isLoggedIn.value = false
    await nextTick()
    mocks.isLoggedIn.value = true
    await vi.advanceTimersByTimeAsync(0)
    expect(input().value).toBe('')
  })

  it('keeps a draft-only contact reachable before their first server-side conversation', async () => {
    const chatter = { id: 2, nickname: '周同学', avatar: '', uuid: '2', has_avatar: false }
    mocks.userInfo.value.id = 1
    mocks.get.mockImplementation(async ({ url }) => {
      if (url === '/api/message/user/') return { status: 200, data: { contents: { results: [], max_page: 1 } } }
      if (url === '/api/user/profile/:id/') return { status: 200, content: chatter }
      return { status: 404, errors: [{ err_code: 'chat_not_exist' }] }
    })
    const router = await mountLayout('/message/inbox?talkTo=2', InBox)
    await vi.advanceTimersByTimeAsync(0)
    const input = () => container.querySelector<HTMLInputElement>('[aria-label="消息内容"]')!
    input().value = '第一次写信'
    input().dispatchEvent(new Event('input', { bubbles: true }))
    await router.push('/message/system')
    await router.push('/message/inbox')
    await vi.advanceTimersByTimeAsync(0)
    const contact = container.querySelector<HTMLButtonElement>('[aria-label="与周同学的对话"]')!
    expect(contact.textContent).toContain('[草稿]')
    contact.click()
    await vi.advanceTimersByTimeAsync(0)
    expect(input().value).toBe('第一次写信')
  })

  it('waits for a slow poll before starting another unread request', async () => {
    let finish!: () => void
    mocks.fetchUnreadCount.mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve }))
    await mountLayout()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    finish(); await Promise.resolve()
    await vi.advanceTimersByTimeAsync(15_000)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledTimes(2)
  })

  it('stops unread polling in hidden tabs and resumes only once per return', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
    await mountLayout()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(mocks.fetchUnreadCount).not.toHaveBeenCalled()
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await nextTick()
    document.dispatchEvent(new Event('visibilitychange'))
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    expect(mocks.fetchUnreadCount).toHaveBeenCalledWith({ background: true })
    hidden.mockReturnValue(true)
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.advanceTimersByTimeAsync(30_000)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    app!.unmount()
    app = undefined
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.advanceTimersByTimeAsync(30_000)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
  })

  it('uses shared unread counts and polls without an extra local count', async () => {
    await mountLayout()

    mocks.userInfo.value = { unread: { unread: { user: 0, reply: 0, like: 0, system: 4 } } }
    await nextTick()
    expect(container.querySelectorAll('nav a')[3]?.textContent).toContain('4')
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    await vi.advanceTimersByTimeAsync(14_999)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    await vi.advanceTimersByTimeAsync(1)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledTimes(2)

    mocks.userInfo.value = { unread: { unread: { user: 0, reply: 0, like: 0, system: 0 } } }
    await nextTick()
    expect(container.querySelectorAll('nav a')[3]?.textContent).not.toContain('4')
  })
  it('keeps the inbox mounted while a logged-in user refreshes in the background', async () => {
    let mounts = 0
    let unmounts = 0
    const inbox = defineComponent({
      setup: () => {
        onMounted(() => { mounts += 1 })
        onUnmounted(() => { unmounts += 1 })
        return () => h('div', { 'data-inbox': '' }, 'Inbox')
      },
    })

    await mountLayout('/message/inbox', inbox)

    mocks.isLoading.value = true
    await nextTick()

    expect(container.querySelector('[data-inbox]')).not.toBeNull()
    expect(mounts).toBe(1)
    expect(unmounts).toBe(0)
    expect(container.querySelector('[data-message-layout]')).not.toBeNull()
    expect(container.querySelector('[data-message-shell]')).not.toBeNull()
  })

  it('still shows the blocking loader during the initial authentication check', async () => {
    mocks.isLoggedIn.value = false
    mocks.isLoading.value = true
    await mountLayout()

    expect(container.querySelector('[role="status"][aria-label="正在加载消息中心"]')).not.toBeNull()
    expect(container.textContent).not.toContain('需要登录')
  })

  it('lets login supply the first count and skips polls after logout', async () => {
    mocks.isLoggedIn.value = false
    mocks.isLoading.value = true
    await mountLayout()
    expect(mocks.fetchUnreadCount).not.toHaveBeenCalled()
    mocks.isLoggedIn.value = true
    mocks.isLoading.value = false
    await nextTick()
    expect(mocks.fetchUnreadCount).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(15_000)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    expect(container.querySelector('[data-message-shell]')).not.toBeNull()

    mocks.isLoggedIn.value = false
    await nextTick()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(mocks.fetchUnreadCount).toHaveBeenCalledOnce()
    expect(container.querySelector('[data-message-shell]')).toBeNull()
  })

  it('links the login gate back to the requested conversation without polling as a guest', async () => {
    mocks.isLoggedIn.value = false
    const router = await mountLayout('/message/inbox?talkTo=42')
    const login = container.querySelector<HTMLAnchorElement>('a[href^="/login"]')!
    expect(login).not.toBeNull()
    expect(container.querySelector('[data-message-shell]')).toBeNull()
    await vi.advanceTimersByTimeAsync(30_000)
    expect(mocks.fetchUnreadCount).not.toHaveBeenCalled()

    await new Promise<void>(resolve => {
      const stop = router.afterEach(() => { stop(); resolve() })
      login.click()
    })
    expect(router.currentRoute.value.path).toBe('/login')
    expect(router.currentRoute.value.query.redirect).toBe('/message/inbox?talkTo=42')
  })

  it('keeps collapsed navigation accessible and preserves the host page scroll setting', async () => {
    document.body.style.overflow = 'clip'
    await mountLayout()
    const collapse = container.querySelector<HTMLButtonElement>('[aria-label="收起消息导航"]')!
    collapse.click()
    await nextTick()
    expect(container.querySelector('[aria-label="展开消息导航"]')).not.toBeNull()
    const inboxLink = container.querySelector<HTMLAnchorElement>('nav a[href="/message/inbox"]')!
    expect(inboxLink.getAttribute('aria-label') || inboxLink.textContent).toContain('我的消息')
    expect(document.body.style.overflow).toBe('clip')
    app?.unmount()
    app = undefined
    expect(document.body.style.overflow).toBe('clip')
  })
})
