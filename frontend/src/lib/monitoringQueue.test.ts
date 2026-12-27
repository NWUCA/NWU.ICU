import { IDBFactory } from 'fake-indexeddb'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { monitoringQueue } from './monitoringQueue'
import type { MonitorEvent } from '@/types/api/monitorEvents'

const tabs: ReturnType<typeof monitoringQueue>[] = []
const fetchMock = vi.fn()
const tab = () => {
  const queue = monitoringQueue()
  tabs.push(queue)
  return queue
}
const sample = (ms: number): MonitorEvent => ({
  kind: 'route', ms, id: crypto.randomUUID(), at: Date.now(), release: 'unknown', page: '/', browser: 'Other',
})
const ack = (accepted = 1) => Response.json({ contents: { accepted } })
const waitForPost = async (index: number) => {
  if (fetchMock.mock.calls.length <= index) {
    await vi.waitFor(() => expect(fetchMock.mock.calls.length).toBeGreaterThan(index), { timeout: 3000 })
  }
  return JSON.parse(fetchMock.mock.calls[index][1].body).events as MonitorEvent[]
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['Date', 'setTimeout', 'clearTimeout'] })
  vi.stubGlobal('indexedDB', new IDBFactory())
  vi.stubGlobal('fetch', fetchMock.mockReset().mockImplementation(async () => ack()))
  document.cookie = 'csrftoken=test; path=/'
})

afterEach(() => {
  for (const queue of tabs.splice(0)) queue.stop()
  history.replaceState({}, '', '/')
  vi.useRealTimers()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

it('persists 60 samples across offline reloads, removes old events and drains in bounded batches', async () => {
  const online = vi.spyOn(navigator, 'onLine', 'get').mockReturnValue(false)
  const first = tab()
  await first.push(sample(0))
  vi.setSystemTime(Date.now() + 86_400_001)
  const events = Array.from({ length: 61 }, (_, i) => sample(i + 1))
  await Promise.all(events.map(first.push))
  first.stop()
  tab()
  await vi.advanceTimersByTimeAsync(5000)
  expect(fetchMock).not.toHaveBeenCalled()
  online.mockReturnValue(true)
  window.dispatchEvent(new Event('online'))
  for (let i = 0; i < 3; i++) {
    // Acknowledging the previous batch is an asynchronous IndexedDB transaction.
    await vi.waitFor(async () => {
      await vi.advanceTimersByTimeAsync(5000)
      expect(fetchMock.mock.calls.length).toBeGreaterThan(i)
    }, { timeout: 3000 })
    expect(await waitForPost(i)).toEqual(events.slice(i * 20 + 1, i * 20 + 21))
  }
})

it('skips expired events, preserves a concurrent write from a different tab and retries with the same ID', async () => {
  const first = tab()
  const second = tab()
  await first.push({ ...sample(1), at: Date.now() - 86_400_001 })
  const initial = sample(2)
  const later = sample(3)
  await first.push(initial)
  let complete!: (result: Response) => void
  fetchMock.mockRejectedValueOnce(new TypeError()).mockImplementationOnce(() => new Promise(resolve => { complete = resolve }))
  await vi.advanceTimersByTimeAsync(5000)
  expect(await waitForPost(0)).toEqual([initial])
  expect(await waitForPost(1)).toEqual([initial])
  await second.push(later)
  complete(ack())
  await vi.waitFor(async () => {
    await vi.advanceTimersByTimeAsync(10_000)
    expect(fetchMock.mock.calls.length).toBeGreaterThan(2)
  }, { timeout: 3000 })
  expect(await waitForPost(2)).toEqual([later])
})

it.each([
  '<html>Proxy error</html>', '', '{}', '{"contents":{}}',
  '{"contents":{"accepted":"1"}}', '{"contents":{"accepted":-1}}',
  '{"contents":{"accepted":0.5}}', '{"contents":{"accepted":2}}',
])('retries the same event after a 200 without a valid acknowledgement: %j', async (body) => {
  vi.stubGlobal('indexedDB', undefined)
  fetchMock.mockResolvedValueOnce(new Response(body))
  const event = sample(1)
  await tab().push(event)
  await vi.advanceTimersByTimeAsync(5000)
  expect(await waitForPost(0)).toEqual([event])
  await vi.advanceTimersByTimeAsync(9999)
  expect(fetchMock).toHaveBeenCalledOnce()
  await vi.advanceTimersByTimeAsync(1)
  expect(fetchMock).toHaveBeenCalledTimes(2)
  expect(await waitForPost(1)).toEqual([event])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(fetchMock).toHaveBeenCalledTimes(2)
})

it.each([0, 1, 2])('drains the whole batch when the server inserts %i of 2 events after deduplication', async (accepted) => {
  vi.stubGlobal('indexedDB', undefined)
  fetchMock.mockResolvedValueOnce(ack(accepted))
  const queue = tab()
  const events = [sample(1), sample(2)]
  await Promise.all(events.map(queue.push))
  await vi.advanceTimersByTimeAsync(5000)
  expect(await waitForPost(0)).toEqual(events)
  const next = sample(3)
  await queue.push(next)
  await vi.advanceTimersByTimeAsync(5000)
  expect(await waitForPost(1)).toEqual([next])
})

it('respects Retry-After in memory when storage is unavailable and drops a rejected batch', async () => {
  vi.stubGlobal('indexedDB', undefined)
  const queue = tab()
  fetchMock.mockResolvedValueOnce(new Response('{}', { status: 429, headers: { 'Retry-After': '60' } }))
    .mockResolvedValueOnce(new Response('{}', { status: 400 }))
  const event = sample(20)
  await queue.push(event)
  await vi.advanceTimersByTimeAsync(5000)
  expect(await waitForPost(0)).toEqual([event])
  await vi.advanceTimersByTimeAsync(59_999)
  expect(fetchMock).toHaveBeenCalledOnce()
  await vi.advanceTimersByTimeAsync(1)
  expect(await waitForPost(1)).toEqual([event])
  await vi.advanceTimersByTimeAsync(60_000)
  expect(fetchMock).toHaveBeenCalledTimes(2)
  const next = sample(21)
  await queue.push(next)
  await vi.advanceTimersByTimeAsync(5000)
  expect(await waitForPost(2)).toEqual([next])
})

it('keeps a queued public event private during management navigation and reconnect', async () => {
  const event = sample(42)
  await tab().push(event)
  history.replaceState({}, '', '/MANAGE/monitoring')
  await vi.advanceTimersByTimeAsync(5000)
  window.dispatchEvent(new Event('online'))
  await vi.advanceTimersByTimeAsync(5000)
  expect(fetchMock).not.toHaveBeenCalled()
  history.replaceState({}, '', '/home')
  window.dispatchEvent(new Event('online'))
  await vi.advanceTimersByTimeAsync(1)
  expect(await waitForPost(0)).toEqual([event])
})

it('does not post from a stopped queue on reconnect', async () => {
  const queue = tab()
  await queue.push(sample(42))
  queue.stop()
  window.dispatchEvent(new Event('online'))
  await vi.advanceTimersByTimeAsync(5000)
  expect(fetchMock).not.toHaveBeenCalled()
})
