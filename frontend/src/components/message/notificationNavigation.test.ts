import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import Likes from './Likes.vue'
import Replies from './Replies.vue'
import { mockNoticeLayout } from './noticeTestLayout'

const mocks = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), error: vi.fn(), unread: vi.fn() }))
vi.mock('@/lib/useUser', () => ({ useUser: () => ({ fetchUnreadCount: mocks.unread }) }))
vi.mock('@/lib/requests', () => ({ api: { get: mocks.get, post: mocks.post } }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: mocks.error }) }))
vi.mock('@/components/common/UserAvatar.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/tinyComponents/Time.vue', () => ({ default: { render: () => null } }))
const response = (page: number) => ({ status: 200, content: { page, count: 20, max_page: 2, results: [{
  id: page, version: String(1000 + page), datetime: '', created_by: { id: 9, nickname: '回复人', avatar: '' },
  course: { id: 42, name: `第${page}页课程` }, reply: { id: 28 + page, content: `第${page}页回复` }, raw_post: { id: page, classify: 'review', content: '' },
  raw_info: { course: { id: 42, name: `第${page}页课程` }, raw_post: { id: page, classify: 'review', content: `第${page}页点赞` } }, like: { like: 1, dislike: 0 },
}] } })
const deferred = () => {
  let resolve!: (value: unknown) => void
  let reject!: (error: Error) => void
  const promise = new Promise((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}
const flush = async () => {
  await vi.advanceTimersByTimeAsync(650)
  for (let i = 0; i < 10; i++) { await Promise.resolve(); await nextTick() }
}
let app: App | undefined
let container: HTMLDivElement
beforeEach(() => {
  mockNoticeLayout()
  window.history.replaceState({}, '')
  mocks.get.mockReset().mockResolvedValue(response(1))
  mocks.post.mockReset().mockImplementation(async ({ query }) => ({ status: 200, content: { updated: query.ids.length } }))
  mocks.error.mockClear()
  mocks.unread.mockClear()
  vi.spyOn(window, 'scrollTo').mockImplementation(() => {})
  container = document.createElement('div'); document.body.append(container)
})
afterEach(() => { app?.unmount(); app = undefined; container.remove(); vi.restoreAllMocks(); vi.useRealTimers() })

for (const [name, component] of [['likes', Likes], ['replies', Replies]] as const) {
  describe(`${name} notification navigation`, () => {
    const receipt = (id: number) => name === 'likes'
      ? { ids: [id], versions: { [id]: String(1000 + id) } }
      : { ids: [id] }
    const mount = async () => {
      const router = createRouter({ history: createMemoryHistory(), routes: [
        { path: `/message/${name}`, component },
        { path: '/user/:id', component: { render: () => null } },
        { path: '/guestbook/:id', component: { render: () => null } },
        { path: '/review/course/:id', component: { render: () => h('p', 'course detail') } },
      ] })
      await router.push(`/message/${name}`)
      app = createApp(RouterView).use(router)
      app.mount(container); await flush()
      return router
    }

    if (name === 'replies') {
      it('shows the anonymous owner without a profile link while preserving the discussion link', async () => {
        mocks.get.mockResolvedValueOnce({ status: 200, content: { page: 1, max_page: 1, count: 1, results: [{
          id: 81, source: 'guestbook', datetime: '', reply: { id: 10, content: '另外补充' },
          created_by: { id: null, nickname: '匿名楼主', avatar: 'default' },
          guestbook: { root_id: 1, entry_id: 10, target_id: 9 },
        }] } })
        await mount()
        expect(container.textContent).toContain('匿名楼主')
        expect(container.querySelector('a[href^="/user/"]')).toBeNull()
        expect(container.querySelector('a[href="/guestbook/1?focus=10"]')).not.toBeNull()
      })
    }

    if (name === 'likes') {
      it.each([0, 1])('reloads once after only %i of two like versions were read, without acknowledging replacements', async updated => {
        const original = response(1)
        original.content.results = [1, 2].map(id => ({ ...response(id).content.results[0], unread: true }))
        const latest = response(1)
        latest.content.results = original.content.results.map((item, i) => ({
          ...item, unread: i >= updated, version: String(2000 + item.id),
        }))
        mocks.get.mockResolvedValueOnce(original).mockResolvedValueOnce(latest)
        mocks.post.mockResolvedValueOnce({ status: 200, content: { updated } })
        await mount()
        await vi.advanceTimersByTimeAsync(5000)
        expect(mocks.get).toHaveBeenCalledTimes(2)
        expect(mocks.post).toHaveBeenCalledOnce()
        expect(mocks.unread).toHaveBeenCalledOnce()
        expect(container.querySelectorAll('article .sr-only')).toHaveLength(2 - updated)
        expect(container.querySelector('article[data-notice-id="2"] .sr-only')?.textContent).toBe('未读')
        container.querySelector<HTMLButtonElement>('button[aria-label="将本页通知标为已读"]')!.click()
        await flush()
        expect(mocks.post).toHaveBeenLastCalledWith(expect.objectContaining({
          query: updated
            ? { ids: [2], versions: { 2: '2002' } }
            : { ids: [1, 2], versions: { 1: '2001', 2: '2002' } },
        }))
        expect(container.querySelectorAll('article .sr-only')).toHaveLength(0)
      })
    }

    it('acknowledges only cards that stayed in view, pauses in background, and restores the link position', async () => {
      const page = response(1)
      page.content.results = Array.from({ length: 10 }, (_, i) => ({ ...response(i + 1).content.results[0], unread: true }))
      mocks.get.mockImplementation(async () => structuredClone(page))
      const router = await mount()
      const initial = name === 'likes'
        ? { ids: [1, 2, 3], versions: { 1: '1001', 2: '1002', 3: '1003' } }
        : { ids: [1, 2, 3] }
      expect(mocks.post).toHaveBeenCalledExactlyOnceWith({ url: '/api/message/notifications/read/', query: initial })
      const pane = () => container.querySelector<HTMLElement>('.overflow-y-auto')!
      pane().scrollTop = 540
      pane().dispatchEvent(new Event('scroll'))
      await vi.advanceTimersByTimeAsync(300)
      const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
      document.dispatchEvent(new Event('visibilitychange'))
      await flush()
      expect(mocks.post).toHaveBeenCalledOnce()
      pane().scrollTop = 1250
      hidden.mockReturnValue(false)
      document.dispatchEvent(new Event('visibilitychange'))
      await vi.advanceTimersByTimeAsync(200)
      const target = container.querySelector<HTMLElement>('article[data-notice-id="9"]')!
      target.querySelector<HTMLAnchorElement>('a[href^="/review/course/"]')!.click()
      await flush()
      expect(mocks.post).toHaveBeenCalledTimes(2)
      expect(mocks.post).toHaveBeenLastCalledWith(expect.objectContaining({ query: receipt(9) }))
      await new Promise<void>(resolve => { const stop = router.afterEach(() => { stop(); resolve() }); router.back() })
      await flush()
      expect(pane().scrollTop).toBe(1250)
      expect(mocks.post.mock.calls.at(-1)?.[0].query.ids).toEqual([8, 9, 10])
    })

    it('shows a retryable load error instead of the empty state', async () => {
      mocks.get.mockRejectedValueOnce(new Error('network unavailable'))
      await mount()
      const alert = container.querySelector('[role="alert"]')
      expect(alert?.textContent).toContain(name === 'likes' ? '获取赞列表失败' : '获取回复列表失败')
      expect(container.textContent).not.toContain(name === 'likes' ? '暂无收到的赞' : '暂无收到的回复')
      expect(mocks.post).not.toHaveBeenCalled()
      alert!.querySelector<HTMLButtonElement>('button')!.click()
      await flush()
      expect(container.querySelector('[role="alert"]')).toBeNull()
      expect(container.textContent).toContain(name === 'likes' ? '第1页点赞' : '第1页回复')
      expect(mocks.get).toHaveBeenCalledTimes(2)
      expect(mocks.post).toHaveBeenCalledWith(expect.objectContaining({ query: receipt(1) }))
      expect(mocks.unread).toHaveBeenCalledOnce()
      if (name === 'replies') {
        expect(container.querySelector('a[href="/review/course/42#reply-29"]')).not.toBeNull()
      }
    })

    it('ignores old page results and does not mark stale notifications as read', async () => {
      await mount()
      mocks.post.mockClear()
      const old = deferred(), latest = deferred()
      mocks.get.mockReturnValueOnce(old.promise).mockReturnValueOnce(latest.promise)
      container.querySelector<HTMLButtonElement>('button[aria-label^="刷新"]')!.click(); await flush()
      container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click(); await flush()
      old.resolve(response(1)); await flush()
      expect(container.querySelector('article')).toBeNull()
      expect(mocks.post).not.toHaveBeenCalled()
      latest.resolve(response(2)); await flush()
      expect(container.querySelector('[aria-current="page"]')?.textContent).toBe('2')
      expect(container.textContent).toContain(name === 'likes' ? '第2页点赞' : '第2页回复')
      expect(mocks.post).toHaveBeenCalledWith(expect.objectContaining({ query: receipt(2) }))
    })

    it('keeps the latest results when an earlier refresh fails', async () => {
      await mount()
      const old = deferred(), latest = deferred()
      mocks.get.mockReturnValueOnce(old.promise).mockReturnValueOnce(latest.promise)
      container.querySelector<HTMLButtonElement>('button[aria-label^="刷新"]')!.click(); await flush()
      container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click(); await flush()
      latest.resolve(response(2)); await flush()
      old.reject(new Error('old request')); await flush()
      expect(container.textContent).toContain(name === 'likes' ? '第2页点赞' : '第2页回复')
      expect(mocks.error).not.toHaveBeenCalled()
    })

    it('restores pagination on back from a course and reloads page one on another back', async () => {
      const router = await mount()
      mocks.get.mockImplementation(({ query }) => Promise.resolve(response(query.page)))
      container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click(); await flush()
      await router.push('/review/course/42')
      await new Promise<void>(resolve => { const stop = router.afterEach(() => { stop(); resolve() }); router.back() })
      await flush()
      expect(container.querySelector('[aria-current="page"]')?.textContent).toBe('2')
      expect(container.textContent).toContain(name === 'likes' ? '第2页点赞' : '第2页回复')
      await new Promise<void>(resolve => { const stop = router.afterEach(() => { stop(); resolve() }); router.back() })
      await flush()
      expect(container.querySelector('[aria-current="page"]')?.textContent).toBe('1')
      expect(container.textContent).toContain(name === 'likes' ? '第1页点赞' : '第1页回复')
    })
  })
}
