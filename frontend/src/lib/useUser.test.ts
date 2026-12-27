import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, defineComponent, h, nextTick, type App } from 'vue'
import { api } from '@/lib/requests'
import { useUnreadBadge, useUser } from './useUser'
import ActionButtons from '@/components/navbar/ActionButtons.vue'

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn() } }))

const unread = (system: number) => ({ unread: { user: 0, reply: 0, like: 0, system }, total: system })
const profile: Parameters<ReturnType<typeof useUser>['login']>[0] = {
  id: 1, username: 'tester', nickname: 'Tester', email: 'tester@example.com',
  date_joined: '2026-01-01T00:00:00Z', avatar: '',
  uuid: '00000000-0000-0000-0000-000000000001', has_avatar: false,
  verified: false, is_staff: false, unread: unread(0),
}
const response = (system: number) => ({ status: 200, content: unread(system) }) as never
const deferred = () => {
  let resolve!: (value: never) => void
  const promise = new Promise<never>(res => { resolve = res })
  return { promise, resolve }
}
let app: App | undefined
let container: HTMLDivElement | undefined

beforeEach(() => {
  vi.mocked(api.get).mockReset().mockResolvedValue(response(0))
  useUser(false).login(profile)
})
afterEach(() => {
  app?.unmount(); app = undefined
  container?.remove(); container = undefined
  useUser(false).logout()
  vi.restoreAllMocks()
  vi.useRealTimers()
})

describe('shared unread counts', () => {
  it('refreshes the visible badge once a minute outside messages and stops for hidden tabs and guests', async () => {
    vi.useFakeTimers()
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
    let messages = false
    const pending = deferred()
    vi.mocked(api.get).mockReturnValueOnce(pending.promise)
    container = document.createElement('div')
    app = createApp({ setup() {
      useUnreadBadge(() => messages)
      return () => null
    } })
    app.mount(container)
    await vi.advanceTimersByTimeAsync(59_999)
    expect(api.get).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(60_001)
    expect(api.get).toHaveBeenCalledExactlyOnceWith({ url: '/api/message/unread/' })
    pending.resolve(response(4))
    await nextTick()
    expect(useUser(false).userInfo.value?.unread.total).toBe(4)
    messages = true
    await vi.advanceTimersByTimeAsync(60_000)
    messages = false
    hidden.mockReturnValue(true)
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.advanceTimersByTimeAsync(60_000)
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    expect(api.get).toHaveBeenCalledOnce()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(api.get).toHaveBeenCalledTimes(2)
    useUser(false).logout()
    await vi.advanceTimersByTimeAsync(60_000)
    expect(api.get).toHaveBeenCalledTimes(2)
  })

  it('skips the unread endpoint until a profile confirms a signed-in user', async () => {
    useUser(false).logout()
    const pending = deferred()
    vi.mocked(api.get).mockReturnValueOnce(pending.promise)
    const request = useUser(false).fetchUserInfo()
    expect(api.get).toHaveBeenCalledExactlyOnceWith({ url: '/api/user/profile/' })
    pending.resolve({ status: 401 } as never)
    await request
    expect(api.get).toHaveBeenCalledOnce()
  })

  it('combines overlapping background refreshes but allows an explicit read refresh', async () => {
    const counts = deferred()
    vi.mocked(api.get).mockReturnValueOnce(counts.promise).mockResolvedValueOnce(response(0))
    const { fetchUnreadCount } = useUser(false)
    const pending = fetchUnreadCount({ background: true })
    await fetchUnreadCount({ background: true })
    expect(api.get).toHaveBeenCalledOnce()
    counts.resolve(response(2))
    await pending
    await fetchUnreadCount({ background: true })
    expect(api.get).toHaveBeenCalledOnce()
    await fetchUnreadCount()
    expect(api.get).toHaveBeenCalledTimes(2)
    expect(useUser(false).userInfo.value?.unread.total).toBe(0)
  })

  it('defers counts for a hidden tab and refreshes after it becomes visible', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: profile } as never)
      .mockResolvedValueOnce(response(3))
    const user = useUser(false)
    await user.fetchUserInfo()
    expect(api.get).toHaveBeenCalledExactlyOnceWith({ url: '/api/user/profile/' })
    hidden.mockReturnValue(false)
    await user.fetchUnreadCount({ background: true })
    expect(user.userInfo.value?.unread.total).toBe(3)
  })

  it.each([503, 403])('retains identity when the profile returns %s', async status => {
    vi.mocked(api.get).mockResolvedValue({ status } as never)
    await useUser(false).fetchUserInfo()
    expect(useUser(false).isLoggedIn.value).toBe(true)
    expect(useUser(false).userInfo.value?.id).toBe(profile.id)
    expect(useUser(false).profileError.value).toContain('重试')
  })

  it('retains identity on disconnection and clears the error after retry', async () => {
    vi.mocked(api.get).mockRejectedValue(new TypeError('Failed to fetch'))
    await useUser(false).fetchUserInfo()
    expect(useUser(false).isLoggedIn.value).toBe(true)
    expect(useUser(false).profileError.value).not.toBe('')
    vi.mocked(api.get).mockImplementation(({ url }) => Promise.resolve({ status: 200, content: url === '/api/user/profile/' ? profile : unread(1) } as never))
    await useUser(false).fetchUserInfo()
    expect(useUser(false).profileError.value).toBe('')
    expect(useUser(false).userInfo.value?.unread.total).toBe(1)
  })

  it.each([401, 503])('does not log out when only unread counts return %s', async status => {
    useUser(false).login({ ...profile, unread: unread(3) })
    vi.mocked(api.get).mockImplementation(({ url }) => Promise.resolve(url === '/api/user/profile/' ? { status: 200, content: profile } as never : { status } as never))
    await useUser(false).fetchUserInfo()
    expect(useUser(false).isLoggedIn.value).toBe(true)
    expect(useUser(false).userInfo.value?.unread.total).toBe(3)
  })

  it('makes the profile available before a slow count request finishes', async () => {
    useUser(false).logout()
    const counts = deferred()
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: profile } as never).mockReturnValueOnce(counts.promise)
    const request = useUser(false).fetchUserInfo()
    await request
    expect(useUser(false).isLoggedIn.value).toBe(true)
    expect(useUser(false).isLoading.value).toBe(false)
    counts.resolve(response(4)); await Promise.resolve(); await nextTick()
    expect(useUser(false).userInfo.value?.unread.total).toBe(4)
  })

  it('clears identity only for a current profile 401', async () => {
    vi.mocked(api.get).mockResolvedValue({ status: 401 } as never)
    await useUser(false).fetchUserInfo()
    expect(useUser(false).isLoggedIn.value).toBe(false)
    expect(useUser(false).userInfo.value).toBeNull()
  })

  it('ignores an expired profile response after another login', async () => {
    const old = deferred()
    vi.mocked(api.get).mockReturnValueOnce(old.promise).mockResolvedValueOnce(response(0))
    const request = useUser(false).fetchUserInfo()
    useUser(false).login({ ...profile, id: 2 })
    old.resolve({ status: 401 } as never); await request
    expect(useUser(false).userInfo.value?.id).toBe(2)
  })

  it('shares a pending profile only within the same session', async () => {
    const old = deferred()
    vi.mocked(api.get).mockReturnValueOnce(old.promise)
      .mockResolvedValueOnce({ status: 200, content: { ...profile, id: 2, nickname: 'Updated' } } as never)
    const user = useUser(false)
    const first = user.fetchUserInfo()
    expect(user.fetchUserInfo()).toBe(first)
    user.login({ ...profile, id: 2 })
    await user.fetchUserInfo()
    old.resolve({ status: 401 } as never)
    await first
    expect(user.userInfo.value?.nickname).toBe('Updated')
  })

  it('lets a login refresh supersede a pending focus check', async () => {
    const old = deferred()
    vi.mocked(api.get).mockReturnValueOnce(old.promise)
      .mockResolvedValueOnce({ status: 200, content: { ...profile, id: 2 } } as never)
    const user = useUser(false)
    const pending = user.fetchUserInfo()
    await user.fetchUserInfo(true)
    old.resolve({ status: 401 } as never)
    await pending
    expect(user.userInfo.value?.id).toBe(2)
    expect(user.isLoading.value).toBe(false)
  })

  it('refreshes unread counts without a profile request or authentication loader', async () => {
    vi.mocked(api.get).mockResolvedValue(response(3))
    await useUser(false).fetchUnreadCount()
    expect(api.get).toHaveBeenCalledWith({ url: '/api/message/unread/' })
    expect(api.get).toHaveBeenCalledOnce()
    expect(useUser(false).userInfo.value?.unread.total).toBe(3)
    expect(useUser(false).isLoading.value).toBe(false)
  })

  it('ignores an older poll after a newer read refresh', async () => {
    const old = deferred(), latest = deferred()
    vi.mocked(api.get).mockReturnValueOnce(old.promise).mockReturnValueOnce(latest.promise)
    const oldRequest = useUser(false).fetchUnreadCount()
    const latestRequest = useUser(false).fetchUnreadCount()
    latest.resolve(response(0)); await latestRequest
    old.resolve(response(7)); await oldRequest
    expect(useUser(false).userInfo.value?.unread.total).toBe(0)
  })

  it('ignores a request from a previous login even for the same account', async () => {
    const old = deferred()
    vi.mocked(api.get).mockReturnValueOnce(old.promise)
    const request = useUser(false).fetchUnreadCount()
    useUser(false).logout()
    useUser(false).login(profile)
    old.resolve(response(7)); await request
    expect(useUser(false).userInfo.value?.unread.total).toBe(0)
  })

  it('keeps a newer read refresh when a slower profile refresh finishes', async () => {
    const profileResponse = deferred(), latestUnread = deferred()
    useUser(false).login({ ...profile, unread: unread(7) })
    vi.mocked(api.get)
      .mockReturnValueOnce(profileResponse.promise)
      .mockReturnValueOnce(latestUnread.promise)
    const profileRequest = useUser(false).fetchUserInfo()
    const latestRequest = useUser(false).fetchUnreadCount()
    latestUnread.resolve(response(0)); await latestRequest
    profileResponse.resolve({ status: 200, content: profile } as never)
    await profileRequest
    expect(api.get).toHaveBeenCalledTimes(2)
    expect(useUser(false).userInfo.value?.unread.total).toBe(0)
  })

  it('retains the shared counts and login on an unsuccessful refresh', async () => {
    useUser(false).login({ ...profile, unread: unread(3) })
    vi.mocked(api.get).mockResolvedValue({ status: 503 } as never)
    await useUser(false).fetchUnreadCount()
    expect(useUser(false).userInfo.value?.unread.total).toBe(3)
    expect(useUser(false).isLoggedIn.value).toBe(true)
  })

  it('updates the top notification badge from the same shared data', async () => {
    vi.mocked(api.get).mockImplementation(({ url }) => Promise.resolve({
      status: 200, content: url === '/api/user/profile/' ? profile : unread(0),
    } as never))
    container = document.createElement('div'); document.body.append(container)
    app = createApp(ActionButtons)
    app.component('RouterLink', defineComponent({ setup: (_, { slots }) => () => h('a', slots.default?.()) }))
    app.mount(container)
    for (let i = 0; i < 8; i += 1) { await Promise.resolve(); await nextTick() }
    expect(container.querySelector('a span')).toBeNull()

    vi.mocked(api.get).mockResolvedValue(response(5))
    await useUser(false).fetchUnreadCount(); await nextTick()
    expect(container.querySelector('a span')?.textContent?.trim()).toBe('5')
    vi.mocked(api.get).mockResolvedValue(response(0))
    await useUser(false).fetchUnreadCount(); await nextTick()
    expect(container.querySelector('a span')).toBeNull()
  })
})
