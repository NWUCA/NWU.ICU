import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, ref, type App, type Ref } from 'vue'
import ChatView from './ChatView.vue'
import { chatDraftsKey, createChatDrafts } from '@/lib/chatDrafts'
import { useModalLayer } from '@/lib/useModalLayer'
import * as messageCursor from '@/lib/messageCursor'
import type { APIUserMessageDetail, APIUserMessageList } from '@/types/api/messages/inbox'

const mocks = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), error: vi.fn() }))
vi.mock('@/lib/requests', () => ({ api: { get: mocks.get, post: mocks.post } }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: mocks.error }) }))
vi.mock('@/lib/useUser', () => ({ useUser: () => ({ userInfo: ref({
  id: 1, nickname: 'Me', avatar: '', uuid: 'me', has_avatar: false,
}) }) }))
vi.mock('@/components/common/UserAvatar.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/tinyComponents/Time.vue', () => ({ default: { render: () => null } }))

type ChatTarget = APIUserMessageList['response']['results'][number]
const target = (id: number): ChatTarget => ({
  conversation_id: id, chatter: { id, nickname: `User ${id}`, avatar: '', uuid: String(id), has_avatar: false },
  last_message: { id: null, content: '', datetime: null }, unread_count: 2,
})
const item = (id: number, chatterId = 2, content = `message ${id}`): APIUserMessageDetail['response']['results'][number] => ({
  id, chatter: target(chatterId).chatter, content, datetime: `2026-09-21T00:00:${String(id).padStart(2, '0')}Z`,
})
const detail = (results = [item(10)], hasMore = false) => ({ status: 200, content: {
  conversation_id: 1, count: results.length, results, has_more: hasMore, has_older: hasMore, has_newer: false,
  first_unread_id: results.find(row => row.chatter.id !== 1)?.id ?? null, last_read_message_id: 0, unread_count: results.length,
  before_id: results[0]?.id ?? null, after_id: results.at(-1)?.id ?? null,
  snapshot_latest_message_id: results.at(-1)?.id ?? 0,
} })
const deferred = <T,>() => {
  let resolve!: (result: T) => void
  let reject!: (error: Error) => void
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej })
  return { promise, resolve, reject }
}
const flush = async () => {
  for (let i = 0; i < 10; i++) { await Promise.resolve(); await nextTick() }
}

let app: App | undefined
let container: HTMLDivElement
let selected: Ref<ChatTarget>
const read = vi.fn()
const syncSummary = vi.fn()
const mount = async () => {
  selected = ref(target(2))
  app = createApp({ render: () => h(ChatView, { chatTarget: selected.value, onRead: read, syncSummary }) })
  app.mount(container)
  await flush()
  await vi.advanceTimersByTimeAsync(400)
}
const switchTo = async (id: number) => { selected.value = target(id); await flush() }
const scroller = () => container.querySelector<HTMLDivElement>('.overflow-y-auto')!
const input = () => container.querySelector<HTMLInputElement>('input')!
const draft = async (content: string) => {
  input().value = content
  input().dispatchEvent(new Event('input', { bubbles: true }))
  await flush()
}
const send = async () => {
  input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  await flush()
}
const sendButton = () => container.querySelector<HTMLButtonElement>('button[aria-label="发送消息"]')!
const resolveFailure = async (action: '重试发送' | '放弃重试') => {
  const buttons = container.querySelectorAll<HTMLButtonElement>('[role="alert"] button')
  ;[...buttons].find(button => button.textContent === action)!.click()
  await flush()
}
const submissions = () => mocks.post.mock.calls.filter(([req]) => req.url === '/api/message/').map(([req]) => req.query)
const loadOlder = async () => {
  scroller().scrollTop = 0
  scroller().dispatchEvent(new Event('scroll'))
  await vi.advanceTimersByTimeAsync(200)
  await flush()
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.clearAllMocks()
  mocks.get.mockReset().mockResolvedValue(detail())
  mocks.post.mockReset().mockImplementation(async ({ query }) => ({ status: 200, content: {
    last_read_message_id: query.through_message_id, unread_count: 0, snapshot_latest_message_id: query.through_message_id,
  } }))
  // jsdom has no layout. Treat incoming rows as visible at the bottom by default.
  vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
    const pane = scroller()
    const top = this.dataset.incoming && pane?.clientHeight ? pane.scrollHeight - pane.scrollTop - 60 : 0
    return new DOMRect(0, top, 320, this.dataset.incoming ? 60 : (pane?.clientHeight || 480))
  })
  container = document.createElement('div')
  document.body.append(container)
})
afterEach(() => {
  app?.unmount()
  app = undefined
  container.remove()
  vi.useRealTimers()
  vi.restoreAllMocks()
})

describe('conversation identity and asynchronous requests', () => {
  it('waits until visible to open a conversation and leaves an idle history untouched', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(true)
    mocks.get.mockResolvedValueOnce(detail()).mockResolvedValue(detail([]))
    await mount()
    await vi.advanceTimersByTimeAsync(10_000)
    expect(mocks.get).not.toHaveBeenCalled()
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await flush()
    await vi.advanceTimersByTimeAsync(400)
    expect(mocks.get).toHaveBeenCalledOnce()
    expect(read).toHaveBeenCalledOnce()
    const merge = vi.spyOn(messageCursor, 'mergeByMessageId')
    await vi.advanceTimersByTimeAsync(5000)
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(merge).not.toHaveBeenCalled()
    expect(read).toHaveBeenCalledOnce()
    expect(container.textContent).toContain('message 10')
  })

  it('does not read or advance a hidden conversation and catches up on return', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
    const inFlight = deferred<ReturnType<typeof detail>>()
    mocks.get.mockResolvedValueOnce(detail()).mockReturnValueOnce(inFlight.promise)
      .mockResolvedValueOnce(detail([item(11), item(12)]))
    await mount()
    await vi.advanceTimersByTimeAsync(5000)
    hidden.mockReturnValue(true)
    document.dispatchEvent(new Event('visibilitychange'))
    inFlight.resolve(detail([item(11)], true))
    await vi.advanceTimersByTimeAsync(15_000)
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(read).toHaveBeenCalledOnce()
    expect(container.textContent).not.toContain('message 11')
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await flush()
    await vi.advanceTimersByTimeAsync(400)
    expect(mocks.get).toHaveBeenCalledTimes(3)
    expect(mocks.get).toHaveBeenLastCalledWith({ url: '/api/message/user/:id', params: { id: 2 }, query: { after_id: 10, include_count: false } })
    expect(container.textContent).toContain('message 11')
    expect(container.textContent).toContain('message 12')
    expect(mocks.post).toHaveBeenLastCalledWith({ url: '/api/message/user/:id/read/', params: { id: 2 }, query: { through_message_id: 12 } })
  })

  it('does not overlap slow initialization and retries a hidden first page on return', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
    const initial = deferred<ReturnType<typeof detail>>()
    mocks.get.mockReturnValueOnce(initial.promise).mockResolvedValueOnce(detail([item(11)]))
    await mount()
    await vi.advanceTimersByTimeAsync(10_000)
    expect(mocks.get).toHaveBeenCalledOnce()
    hidden.mockReturnValue(true)
    document.dispatchEvent(new Event('visibilitychange'))
    initial.resolve(detail())
    await flush()
    expect(mocks.post).not.toHaveBeenCalled()
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await flush()
    await vi.advanceTimersByTimeAsync(400)
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(mocks.get).toHaveBeenLastCalledWith({ url: '/api/message/user/:id', params: { id: 2 }, query: { start: 'unread' } })
    expect(container.textContent).toContain('message 11')
    expect(mocks.post).toHaveBeenCalledOnce()
  })

  it('shows an actionable error instead of an empty conversation when initial loading fails', async () => {
    mocks.get.mockRejectedValueOnce(new Error('offline'))
    await mount()
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('消息加载失败')
    expect(container.textContent).not.toContain('没有更多消息')
    container.querySelector<HTMLButtonElement>('[role="alert"] button')!.click(); await flush()
    expect(container.querySelector('[role="alert"]')).toBeNull()
    expect(container.textContent).toContain('message 10')
  })

  it('keeps a failed message until explicitly dismissed without discarding the next draft', async () => {
    await mount()
    mocks.post.mockResolvedValueOnce({ status: 500, errors: [] })
    await draft('retry this message')
    await send()
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('retry this message')
    await draft('second message')
    expect(sendButton().disabled).toBe(true)
    await send()
    expect(submissions()).toHaveLength(1)
    await resolveFailure('放弃重试')
    expect(input().value).toBe('second message')
    expect(sendButton().disabled).toBe(false)
    expect(container.querySelector('[role="alert"]')).toBeNull()
    expect(submissions()).toHaveLength(1)
  })

  it('opens a first conversation without an error and allows the first message', async () => {
    const missingConversation = { status: 404, errors: [{ field: 'chat', err_code: 'chat_not_exist', err_msg: '站内信不存在' }] }
    mocks.get.mockResolvedValueOnce(missingConversation).mockResolvedValueOnce(missingConversation)
      .mockResolvedValueOnce(detail([item(1, 1, 'hello')]))
    mocks.post.mockResolvedValueOnce({ status: 201, content: { message: 1, datetime: '2026-09-21T00:00:01Z' } })

    await mount()
    expect(container.textContent).toContain('没有更多消息了')
    expect(mocks.error).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(5000)
    expect(mocks.error).not.toHaveBeenCalled()

    await draft('hello')
    await send()
    expect(mocks.post).toHaveBeenCalledWith({ url: '/api/message/', query: { receiver: 2, content: 'hello', submission_id: expect.any(String) } })
    expect(container.textContent).toContain('hello')
    await vi.advanceTimersByTimeAsync(5000)
    expect(container.textContent?.match(/hello/g)).toHaveLength(1)
    expect(mocks.error).not.toHaveBeenCalled()
  })

  it('preserves loaded history, draft and scroll when the same conversation object refreshes', async () => {
    mocks.get.mockResolvedValueOnce(detail([item(10)], true)).mockResolvedValueOnce(detail([item(5)]))
    await mount()
    await loadOlder()
    await draft('unfinished')
    scroller().scrollTop = 175
    selected.value = { ...target(2), unread_count: 0 }
    await flush()
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(container.textContent).toContain('message 5')
    expect(container.textContent).toContain('message 10')
    expect(input().value).toBe('unfinished')
    expect(scroller().scrollTop).toBe(175)
  })

  it('holds a private draft across mobile close and reopen only inside the same message center', async () => {
    const opened = ref(true)
    app = createApp({ render: () => opened.value ? h(ChatView, { chatTarget: target(2) }) : null })
    app.provide(chatDraftsKey, createChatDrafts())
    app.mount(container)
    await flush()
    await draft('待确认时间')
    opened.value = false
    await flush()
    opened.value = true
    await flush()
    expect(input().value).toBe('待确认时间')
    app.unmount()
    await mount()
    expect(input().value).toBe('')
  })

  it('keeps the second sentence editable and requires a fresh Enter after a slow send succeeds', async () => {
    const first = deferred<unknown>()
    await mount()
    mocks.post.mockReturnValueOnce(first.promise)
    input().focus()
    await draft('第一句')
    await send()
    await draft('第二句')
    await send()
    expect(sendButton().disabled).toBe(true)
    expect(submissions()).toHaveLength(1)
    first.resolve({ status: 201, content: { message: 11, conversation_id: 1, datetime: '2026-09-21T00:00:11Z' } })
    await flush()
    expect(input().value).toBe('第二句')
    expect(document.activeElement).toBe(input())
    expect(sendButton().disabled).toBe(false)
    expect(submissions()).toHaveLength(1)
    mocks.post.mockResolvedValueOnce({ status: 201, content: { message: 12, conversation_id: 1, datetime: '2026-09-21T00:00:12Z' } })
    await send()
    expect(submissions().map(request => request.content)).toEqual(['第一句', '第二句'])
    expect(submissions()[1].submission_id).not.toBe(submissions()[0].submission_id)
    expect(input().value).toBe('')
  })

  it('keeps both sentences on mobile while pending, then retries only the first after reopening', async () => {
    const opened = ref(true)
    const first = deferred<unknown>()
    app = createApp({ render: () => opened.value ? h(ChatView, { chatTarget: target(2) }) : null })
    app.provide(chatDraftsKey, createChatDrafts())
    app.mount(container)
    await flush()
    mocks.post.mockReturnValueOnce(first.promise)
    input().focus()
    await draft('约在图书馆')
    await send()
    expect(document.activeElement).toBe(input())
    expect(input().value).toBe('')
    expect(input().readOnly).toBe(false)
    await draft('下午三点')
    await send()
    expect(submissions()).toHaveLength(1)
    opened.value = false
    await flush()
    opened.value = true
    await flush()
    expect(sendButton().getAttribute('aria-busy')).toBe('true')
    expect(sendButton().disabled).toBe(true)
    expect(input().value).toBe('下午三点')
    opened.value = false
    await flush()
    first.reject(new Error('lost response'))
    await flush()
    opened.value = true
    await flush()
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('约在图书馆')
    expect(input().value).toBe('下午三点')
    const retry = deferred<unknown>()
    mocks.post.mockReturnValueOnce(retry.promise)
    await resolveFailure('重试发送')
    await draft('下午三点在南门')
    await send()
    expect(submissions()).toHaveLength(2)
    expect(submissions()[1]).toEqual(submissions()[0])
    retry.resolve({ status: 201, content: { message: 14, conversation_id: 1, datetime: '2026-09-21T00:00:14Z' } })
    await flush()
    expect(container.querySelector('[role="alert"]')).toBeNull()
    expect(input().value).toBe('下午三点在南门')
    expect(sendButton().disabled).toBe(false)
    expect(container.textContent).toContain('约在图书馆')
  })

  it('ignores IME confirmation, preserves keyboard focus and only retries with the same token', async () => {
    await mount()
    input().focus()
    await draft('稍等，我在查')
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true }))
    input().dispatchEvent(new KeyboardEvent('keyup', { key: 'Enter', bubbles: true }))
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', keyCode: 229, bubbles: true }))
    input().dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', repeat: true, bubbles: true }))
    await flush()
    expect(submissions()).toHaveLength(0)
    mocks.post.mockRejectedValueOnce(new Error('lost response')).mockResolvedValue({
      status: 201, content: { message: 14, conversation_id: 1, datetime: '2026-09-21T00:00:14Z' },
    })
    await send()
    expect(document.activeElement).toBe(input())
    await resolveFailure('重试发送')
    expect(input().value).toBe('')
    await draft('稍等，我在查')
    await send()
    const tokens = submissions().map(req => req.submission_id)
    expect(tokens).toHaveLength(3)
    expect(tokens[0]).toEqual(expect.any(String))
    expect(tokens[1]).toBe(tokens[0])
    expect(tokens[2]).not.toBe(tokens[0])
  })

  it('loads older messages from the button when there is no scrollbar', async () => {
    mocks.get.mockResolvedValueOnce(detail([item(10)], true)).mockResolvedValueOnce(detail([item(5)]))
    await mount()
    scroller().querySelector('button')!.click()
    await flush()
    expect(mocks.get).toHaveBeenLastCalledWith({ url: '/api/message/user/:id', params: { id: 2 }, query: { before_id: 10 } })
    expect(container.textContent).toContain('message 5')
    expect(container.textContent).not.toContain('查看更早消息')
  })

  it('wraps long unbroken message content inside its bubble', async () => {
    const longContent = `https://nwu.icu/disk/${'%E3%80%91'.repeat(40)}`
    mocks.get.mockResolvedValueOnce(detail([item(10, 2, longContent)]))
    await mount()

    const content = Array.from(container.querySelectorAll('p'))
      .find(element => element.textContent === longContent)
    expect(content?.classList.contains('break-words')).toBe(true)
    expect(content?.classList.contains('[overflow-wrap:anywhere]')).toBe(true)
  })

  it('ignores an obsolete initialization even after switching back to its conversation', async () => {
    const first = deferred<ReturnType<typeof detail>>()
    mocks.get.mockReturnValueOnce(first.promise)
      .mockResolvedValueOnce(detail([item(20, 3, 'B current')]))
      .mockResolvedValueOnce(detail([item(30, 2, 'A current')]))
    await mount()
    await switchTo(3)
    await switchTo(2)
    first.resolve(detail([item(10, 2, 'A obsolete')]))
    await flush()
    expect(container.textContent).toContain('A current')
    expect(container.textContent).not.toContain('A obsolete')
    expect(mocks.post).not.toHaveBeenCalledWith(expect.objectContaining({ query: { through_message_id: 10 } }))
  })

  it('keeps the current initialization loading when an older request fails', async () => {
    const first = deferred<ReturnType<typeof detail>>()
    const second = deferred<ReturnType<typeof detail>>()
    mocks.get.mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
    await mount()
    await switchTo(3)
    first.reject(new Error('old failed'))
    await flush()
    expect(container.querySelector('[role="status"][aria-label="正在加载消息"]')).not.toBeNull()
    expect(mocks.error).not.toHaveBeenCalled()
    second.resolve(detail([item(20, 3, 'B current')]))
    await flush()
    expect(container.textContent).toContain('B current')
  })

  it('does not merge an old history response or release the current history request', async () => {
    const oldA = deferred<ReturnType<typeof detail>>()
    const oldB = deferred<ReturnType<typeof detail>>()
    mocks.get.mockResolvedValueOnce(detail([item(10)], true)).mockReturnValueOnce(oldA.promise)
      .mockResolvedValueOnce(detail([item(20, 3, 'B current')], true)).mockReturnValueOnce(oldB.promise)
    await mount()
    await loadOlder()
    await switchTo(3)
    await loadOlder()
    oldA.resolve(detail([item(5, 2, 'A old')]))
    await flush()
    expect(container.textContent).not.toContain('A old')
    expect(container.textContent).toContain('加载更多消息')
    await loadOlder()
    expect(mocks.get).toHaveBeenCalledTimes(4)
    oldB.resolve(detail([item(15, 3, 'B old')]))
    await flush()
    expect(container.textContent).toContain('B old')
  })

  it('stops draining an obsolete new-message page and retains the new conversation polling state', async () => {
    const oldPoll = deferred<ReturnType<typeof detail>>()
    const newPoll = deferred<ReturnType<typeof detail>>()
    mocks.get.mockResolvedValueOnce(detail()).mockReturnValueOnce(oldPoll.promise)
      .mockResolvedValueOnce(detail([item(20, 3, 'B current')])).mockReturnValueOnce(newPoll.promise)
    await mount()
    await vi.advanceTimersByTimeAsync(5000)
    await switchTo(3)
    await vi.advanceTimersByTimeAsync(5000)
    oldPoll.resolve(detail([item(11, 2, 'A new')], true))
    await flush()
    expect(container.textContent).not.toContain('A new')
    expect(mocks.get).toHaveBeenCalledTimes(4)
    await vi.advanceTimersByTimeAsync(5000)
    expect(mocks.get).toHaveBeenCalledTimes(4)
    newPoll.resolve(detail([item(21, 3, 'B new')]))
    await flush()
    expect(container.textContent).toContain('B new')
    expect(mocks.post).not.toHaveBeenCalledWith(expect.objectContaining({ query: { through_message_id: 21 } }))
    await vi.advanceTimersByTimeAsync(400)
    expect(mocks.post).toHaveBeenLastCalledWith({ url: '/api/message/user/:id/read/', params: { id: 3 }, query: { through_message_id: 21 } })
  })

  it('drains all new-message pages using one captured conversation and preserves a history reader position', async () => {
    mocks.get.mockResolvedValueOnce(detail()).mockResolvedValueOnce(detail([item(11)], true))
      .mockResolvedValueOnce(detail([item(12)]))
    await mount()
    Object.defineProperties(scroller(), { scrollHeight: { value: 1000 }, clientHeight: { value: 100 } })
    scroller().scrollTop = 123
    await vi.advanceTimersByTimeAsync(5000)
    await flush()
    expect(container.textContent).toContain('message 11')
    expect(container.textContent).toContain('message 12')
    expect(scroller().scrollTop).toBe(123)
    expect(mocks.get).toHaveBeenNthCalledWith(3, { url: '/api/message/user/:id', params: { id: 2 }, query: { after_id: 11, include_count: false } })
    expect(read).toHaveBeenCalledExactlyOnceWith(2, 10, 0, 10)
    expect(syncSummary).toHaveBeenLastCalledWith(expect.objectContaining({ last_message: expect.objectContaining({ id: 12 }) }), 2)
    const latest = [...container.querySelectorAll('button')].find(button => button.textContent?.includes('继续阅读'))
    expect(latest).toBeDefined()
    latest!.click()
    await flush()
    await vi.advanceTimersByTimeAsync(400)
    expect(read).toHaveBeenLastCalledWith(2, 12, 0, 12)
    expect(container.textContent).not.toContain('继续阅读')
  })

  it('uses the scroll position at delivery when a reader moves during a slow poll', async () => {
    const poll = deferred<ReturnType<typeof detail>>()
    mocks.get.mockResolvedValueOnce(detail()).mockReturnValueOnce(poll.promise)
    await mount()
    Object.defineProperties(scroller(), { scrollHeight: { value: 1000 }, clientHeight: { value: 100 } })
    scroller().scrollTop = 900
    await vi.advanceTimersByTimeAsync(5000)
    scroller().scrollTop = 125
    poll.resolve(detail([item(11)]))
    await flush()
    expect(scroller().scrollTop).toBe(125)
    expect(read).toHaveBeenCalledExactlyOnceWith(2, 10, 0, 10)
    scroller().scrollTop = 900
    scroller().dispatchEvent(new Event('scroll'))
    await vi.advanceTimersByTimeAsync(400)
    expect(read).toHaveBeenLastCalledWith(2, 11, 0, 11)
  })

  it('does not emit an old read acknowledgment for the newly selected conversation', async () => {
    const oldRead = deferred<{ status: number; content: object }>()
    mocks.post.mockReturnValueOnce(oldRead.promise)
    mocks.get.mockResolvedValueOnce(detail()).mockResolvedValueOnce(detail([item(20, 3)]))
    await mount()
    await switchTo(3)
    await vi.advanceTimersByTimeAsync(400)
    read.mockClear()
    oldRead.resolve({ status: 200, content: {} })
    await flush()
    expect(read).not.toHaveBeenCalled()
    expect(mocks.post.mock.calls.map(([request]) => request.params.id)).toEqual([2, 3])
  })

  it('polls an empty conversation for its first incoming message without an invalid zero cursor', async () => {
    mocks.get.mockResolvedValueOnce(detail([])).mockResolvedValueOnce(detail([item(1, 2, 'first incoming')]))
    await mount()
    await vi.advanceTimersByTimeAsync(5000)
    await flush()
    expect(mocks.get).toHaveBeenLastCalledWith({ url: '/api/message/user/:id', params: { id: 2 }, query: { start: 'unread' } })
    expect(container.textContent).toContain('first incoming')
    expect(read).toHaveBeenCalledWith(2, 1, 0, 1)
    expect(syncSummary).toHaveBeenCalledWith(expect.objectContaining({
      conversation_id: 1, last_message: expect.objectContaining({ id: 1, content: 'first incoming' }),
    }))
  })

  it('syncs a confirmed outgoing message to the original inbox after returning to the list', async () => {
    const sent = deferred<unknown>()
    await mount()
    syncSummary.mockClear()
    mocks.post.mockReturnValueOnce(sent.promise)
    await draft('  on my way  ')
    await send()
    expect(syncSummary).not.toHaveBeenCalled()
    app!.unmount()
    app = undefined
    sent.resolve({ status: 201, content: { message: 12, conversation_id: 7, datetime: '2026-09-21T00:00:12Z' } })
    await flush()
    expect(syncSummary).toHaveBeenCalledWith(expect.objectContaining({
      chatter: target(2).chatter, conversation_id: 7,
      last_message: { id: 12, content: 'on my way', datetime: '2026-09-21T00:00:12Z' },
    }))
  })

  it('does not let sent messages advance the incoming cursor past unseen messages', async () => {
    mocks.get.mockResolvedValueOnce(detail()).mockResolvedValueOnce(detail([item(11, 2, 'unseen incoming'), item(12, 1, 'outgoing')]))
    mocks.post.mockImplementation((request) => Promise.resolve(request.url === '/api/message/'
      ? { status: 201, content: { message: 12, datetime: '2026-09-21T00:00:12Z' } }
      : { status: 200, content: {} }))
    await mount()
    await draft('outgoing')
    await send()
    await vi.advanceTimersByTimeAsync(5000)
    await flush()
    expect(mocks.get).toHaveBeenLastCalledWith({ url: '/api/message/user/:id', params: { id: 2 }, query: { after_id: 10, include_count: false } })
    expect(container.textContent).toContain('unseen incoming')
    expect(container.textContent?.match(/outgoing/g)).toHaveLength(1)
  })

  it('keeps per-conversation drafts and sending states while responses arrive out of order', async () => {
    const sendA = deferred<{ status: number; content: { message: number; datetime: string } }>()
    const sendB = deferred<{ status: number; content: { message: number; datetime: string } }>()
    mocks.post.mockImplementation((request) => request.url === '/api/message/'
      ? request.query.receiver === 2 ? sendA.promise : sendB.promise
      : Promise.resolve({ status: 200, content: {} }))
    await mount()
    await draft('A draft')
    await switchTo(3)
    expect(input().value).toBe('')
    await draft('B draft')
    await switchTo(2)
    expect(input().value).toBe('A draft')
    await send()
    await draft('A next')
    await switchTo(3)
    expect(input().value).toBe('B draft')
    expect(input().disabled).toBe(false)
    await send()
    await draft('B next')
    sendA.resolve({ status: 201, content: { message: 11, datetime: '2026-09-21T00:00:11Z' } })
    await flush()
    expect(input().value).toBe('B next')
    expect(input().readOnly).toBe(false)
    expect(sendButton().disabled).toBe(true)
    expect(container.textContent).not.toContain('A draft')
    sendB.resolve({ status: 201, content: { message: 12, datetime: '2026-09-21T00:00:12Z' } })
    await flush()
    expect(input().value).toBe('B next')
    expect(sendButton().disabled).toBe(false)
    expect(container.textContent).toContain('B draft')
    await switchTo(2)
    expect(input().value).toBe('A next')
    expect(sendButton().disabled).toBe(false)
  })

  it('starts at the first unread, only confirms the visible prefix and pages forward from the loaded end', async () => {
    const first = detail(Array.from({ length: 10 }, (_, i) => item(i + 1)), true)
    Object.assign(first.content, { has_older: false, has_newer: true, unread_count: 12, snapshot_latest_message_id: 12 })
    mocks.get.mockResolvedValueOnce(first).mockResolvedValueOnce(detail([item(11), item(12)]))
    mocks.post.mockImplementation(async ({ query }) => ({ status: 200, content: {
      last_read_message_id: query.through_message_id, unread_count: 12 - query.through_message_id, snapshot_latest_message_id: 12,
    } }))
    let offset = 0
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function (this: HTMLElement) {
      const id = Number(this.dataset.incoming)
      return id ? new DOMRect(0, (id - 1 - offset) * 60, 300, 60) : new DOMRect(0, 0, 300, 180)
    })
    await mount()
    expect(mocks.get.mock.calls[0][0].query).toEqual({ start: 'unread' })
    expect(container.textContent).toContain('以下是未读消息')
    expect(container.textContent).not.toContain('message 11')
    expect(read).toHaveBeenCalledExactlyOnceWith(2, 3, 9, 12)
    await vi.advanceTimersByTimeAsync(5000)
    expect(mocks.get).toHaveBeenCalledOnce()
    offset = 7
    const more = [...scroller().querySelectorAll('button')].find(button => button.textContent?.includes('加载后续'))
    more!.click()
    await flush()
    await vi.advanceTimersByTimeAsync(400)
    expect(mocks.get.mock.lastCall![0].query).toEqual({ after_id: 10, include_count: false })
    expect(container.textContent).toContain('message 12')
    expect(container.textContent).toContain('上方有未读')
    expect(read).toHaveBeenCalledOnce()
    offset = 3
    scroller().dispatchEvent(new Event('scroll'))
    await vi.advanceTimersByTimeAsync(400)
    expect(read).toHaveBeenLastCalledWith(2, 6, 6, 12)
    offset = 6
    scroller().dispatchEvent(new Event('scroll'))
    await vi.advanceTimersByTimeAsync(400)
    expect(read).toHaveBeenLastCalledWith(2, 10, 2, 12)
    offset = 9
    scroller().dispatchEvent(new Event('scroll'))
    await vi.advanceTimersByTimeAsync(400)
    expect(read).toHaveBeenLastCalledWith(2, 12, 0, 12)
  })

  it('cancels an unconfirmed read on hide, skips own messages and accepts a later cross-device receipt', async () => {
    const hidden = vi.spyOn(document, 'hidden', 'get').mockReturnValue(false)
    const initial = deferred<ReturnType<typeof detail>>()
    const synced = detail([])
    Object.assign(synced.content, { last_read_message_id: 24, snapshot_latest_message_id: 24 })
    mocks.get.mockReturnValueOnce(initial.promise).mockResolvedValue(synced)
    await mount()
    initial.resolve(detail([item(20), item(21, 1)]))
    await flush()
    await vi.advanceTimersByTimeAsync(250)
    hidden.mockReturnValue(true)
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.advanceTimersByTimeAsync(800)
    expect(mocks.post).not.toHaveBeenCalled()
    hidden.mockReturnValue(false)
    document.dispatchEvent(new Event('visibilitychange'))
    await vi.advanceTimersByTimeAsync(500)
    expect(read).toHaveBeenCalledExactlyOnceWith(2, 24, 0, 24)
    expect(mocks.post).not.toHaveBeenCalled()
  })

  it('waits for clipped text and for a covering modal to close before confirming a read', async () => {
    let clipped = true
    vi.mocked(HTMLElement.prototype.getBoundingClientRect).mockImplementation(function (this: HTMLElement) {
      if (this.dataset.incoming) return new DOMRect(0, clipped ? 60 : 10, 200, 60)
      return new DOMRect(0, 0, 240, 100)
    })
    await mount()
    expect(read).not.toHaveBeenCalled()
    const overlay = document.createElement('div')
    const open = ref(true)
    const modal = createApp({ setup() { useModalLayer(() => open.value); return () => null } })
    modal.mount(overlay)
    try {
      clipped = false
      scroller().dispatchEvent(new Event('scroll'))
      await vi.advanceTimersByTimeAsync(800)
      expect(read).not.toHaveBeenCalled()
      container.setAttribute('aria-hidden', 'true')
      open.value = false
      await flush()
      await vi.advanceTimersByTimeAsync(500)
      expect(read).not.toHaveBeenCalled()
      container.removeAttribute('aria-hidden')
      await flush()
      await vi.advanceTimersByTimeAsync(399)
      expect(read).not.toHaveBeenCalled()
      await vi.advanceTimersByTimeAsync(1)
      expect(read).toHaveBeenCalledOnce()
    } finally { modal.unmount() }
  })

  it('retries a failed read without advancing past the last incoming message', async () => {
    mocks.get.mockResolvedValueOnce(detail([item(10), item(15, 1)])).mockResolvedValue(detail([]))
    mocks.post.mockRejectedValueOnce(new Error('offline'))
    await mount()
    expect(read).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(5000)
    expect(mocks.post.mock.calls.map(([request]) => request.query.through_message_id)).toEqual([10, 10])
    expect(read).toHaveBeenCalledOnce()
  })

  it('ignores pending responses and debounced scroll work after unmount', async () => {
    const initial = deferred<ReturnType<typeof detail>>()
    mocks.get.mockReturnValueOnce(initial.promise)
    await mount()
    scroller().dispatchEvent(new Event('scroll'))
    app!.unmount()
    app = undefined
    initial.resolve(detail())
    await vi.advanceTimersByTimeAsync(10000)
    await flush()
    expect(mocks.get).toHaveBeenCalledTimes(1)
    expect(mocks.post).not.toHaveBeenCalled()
    expect(mocks.error).not.toHaveBeenCalled()
  })
})
