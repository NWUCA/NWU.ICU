import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, ref, type App } from 'vue'
import { useResourceArchives, type ArchiveController } from './useResourceArchives'
import type { ResourceEntry } from './resourceBrowser'
import type { WorkerReply, WorkerRequest } from './resourceDownload'
import type { TransferReport } from '@/types/api/resourceAccess'
import ResourceArchivePanel from '@/components/disk/ResourceArchivePanel.vue'

const mocks = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), warning: vi.fn() }))
vi.mock('@/lib/requests', () => ({ api: mocks }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ warning: mocks.warning }) }))
const file = (name: string, size = 10): ResourceEntry => ({ name, path: '/' + name, type: 'file', size, modified_at: '' })
const flush = async () => { for (let n = 0; n < 10; n++) { await Promise.resolve(); await nextTick() } }
const ok = (content: unknown) => ({ status: 200, content })
let app: App
let host: HTMLDivElement
let control: ArchiveController
const entries = ref<ResourceEntry[]>([])
const context = ref('/')
class TestWorker {
  static current: TestWorker
  constructor() { TestWorker.current = this }
  postMessage = vi.fn()
  terminate = vi.fn()
  onmessage = vi.fn()
  emit(data: unknown) { this.onmessage({ data }) }
}

beforeEach(() => {
  vi.stubGlobal('Worker', TestWorker)
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {})
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = vi.fn(() => 'blob:file')
    static revokeObjectURL = vi.fn()
  })
  vi.useFakeTimers(); localStorage.clear(); mocks.get.mockReset(); mocks.post.mockReset(); mocks.warning.mockReset()
  mocks.get.mockImplementation(({ url }) => Promise.resolve(ok(url.endsWith('config/')
    ? { max_files: 2, max_bytes: 25, idle_ttl: 1800, queue_limit: 100, anonymous: true } : { tasks: [] })))
  entries.value = [file('a'), file('b'), { ...file('folder'), type: 'directory', size: null }]
  context.value = '/'
  host = document.createElement('div'); document.body.appendChild(host)
})
afterEach(() => { app?.unmount(); host.remove(); localStorage.clear(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals() })
function mount(withPanel = false) {
  app = createApp({ setup() { control = useResourceArchives(entries, context); return () => withPanel ? h(ResourceArchivePanel, { control }) : h('div') } })
  app.mount(host)
}

const description = () => document.querySelector('[role="dialog"] header p')?.textContent
const directMessage = '请保持页面打开，关闭窗口将取消任务。'
const relayMessage = '请保持页面打开，关闭窗口将取消任务~'

describe('mobile archive flow', () => {
  it('checks catalog revisions even when size and modification time have not changed', async () => {
    mount(true)
    await control.startSelection()
    const selected = { ...file('a'), revision: 'original' }
    control.toggle(selected)
    control.reconcile([{ ...selected, revision: 'replacement' }], false)
    expect(control.state.selected).toHaveLength(0)
    control.toggle(selected)
    control.submit()
    mocks.post.mockResolvedValueOnce(ok({}))
    TestWorker.current.emit({ type: 'authorize', index: 0, id: 1 })
    await flush()
    expect(mocks.post.mock.calls[0][0].query).toMatchObject({ path: '/a', revision: 'original' })
  })

  it('checks the whole refreshed directory but preserves selections outside a partial result', async () => {
    mount()
    await control.startSelection()
    control.selectPage()
    control.reconcile([{ ...file('a'), modified_at: '2026-12-25T08:00:00Z' }], false)
    expect(control.state.selected.map(entry => entry.path)).toEqual(['/b'])
    expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining('/a'))
    control.reconcile([file('b', 7)], true)
    expect(control.selectedBytes).toBe(0)
    control.selectPage()
    control.reconcile([file('a')], true)
    expect(control.state.selected.map(entry => entry.path)).toEqual(['/a'])
  })

  it('identifies the outdated file and prevents restarting the stale job', async () => {
    mount(true)
    await control.startSelection()
    control.selectPage()
    control.submit()
    const worker = TestWorker.current
    worker.emit({ type: 'progress', data: { index: 1, received: 0, totalReceived: 10 } })
    worker.emit({ type: 'failed', error: '变更', changed: true })
    await flush()
    const dialog = document.querySelector('[role="dialog"]')!
    expect(control.state.selected.map(entry => entry.path)).toEqual(['/a'])
    expect(dialog.textContent).toContain('/b 已更新')
    expect(dialog.textContent).not.toContain('重试')
    control.retry()
    expect(TestWorker.current).toBe(worker)
    ;[...dialog.querySelectorAll('button')].find(button => button.textContent === '刷新并重新选择')!.click()
    await flush()
    expect(control.state.panel).toBe(false)
  })

  it.each([404, 412, 429, 503])('handles HTTP %i from the second file grant through the ZIP worker', async status => {
    mount(true)
    await control.startSelection()
    control.selectPage()
    entries.value = [file('a')]
    expect(control.offPageCount).toBe(1)

    // Run the worker module in-process. Skip progress to check that the failed
    // grant itself identifies the off-page file, even if the UI still shows /a.
    const scope = {
      onmessage: (_event: { data: WorkerRequest }) => {},
      postMessage: (data: WorkerReply) => {
        if (data.type !== 'progress') TestWorker.current.emit(data)
      },
    }
    const main = self
    vi.stubGlobal('self', scope)
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(new Response('0123456789')))
    vi.resetModules()
    await import('./resourceDownload.worker')
    vi.stubGlobal('self', main)
    mocks.post.mockResolvedValueOnce(ok({ ...file('a'), version: 'first', url: '/a', resume: null }))
      .mockResolvedValueOnce({ status, errors: status === 412 ? [{ err_code: 'resource_changed' }] : [] })
    control.submit()
    const worker = TestWorker.current
    worker.postMessage.mockImplementation((data: WorkerRequest) => scope.onmessage({ data }))
    scope.onmessage({ data: worker.postMessage.mock.calls[0][0] })
    await vi.waitFor(() => expect(control.state.busy).toBe(false))
    expect(mocks.post.mock.calls.map(([request]) => request.query.path)).toEqual(['/a', '/b'])
    const panel = document.querySelector('[role="dialog"]')!
    if (status === 503 || status === 429) {
      if (status === 429) expect(panel.textContent).toContain('下载请求过于频繁')
      expect(control.state.changedPath).toBe('')
      expect(control.state.selected.map(entry => entry.path)).toEqual(['/a', '/b'])
      expect(panel.textContent).toContain('重试')
      control.retry()
      expect(TestWorker.current).not.toBe(worker)
      expect(control.state.busy).toBe(true)
    } else {
      expect(control.state.changedPath).toBe('/b')
      expect(control.state.selected.map(entry => entry.path)).toEqual(['/a'])
      expect(panel.textContent).toContain('/b 已更新或不再可用')
      expect(panel.textContent).toContain('刷新并重新选择')
      control.retry()
      expect(TestWorker.current).toBe(worker)
    }
  })

  it('does not discard a selection when only the resume route returns 404', async () => {
    mount()
    await control.startSelection()
    control.selectPage()
    control.submit()
    mocks.post.mockResolvedValueOnce({ status: 404 })
    const worker = TestWorker.current
    worker.emit({ type: 'authorize', id: 2, index: 1, resume: 'proof' })
    await flush()
    expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'grant', id: 2, error: expect.any(String) })
    expect(control.state.selected).toHaveLength(2)
  })

  it('offers a refresh when the native single-file fallback cannot find the selected file', async () => {
    mount(true)
    await control.startSelection()
    control.selectPage()
    mocks.post.mockResolvedValueOnce({ status: 404 })
    control.submit(file('b'))
    TestWorker.current.emit({ type: 'native' })
    await flush()
    expect(control.state.changedPath).toBe('/b')
    expect(control.state.selected.map(entry => entry.path)).toEqual(['/a'])
    expect(document.querySelector('[role="dialog"]')!.textContent).toContain('刷新并重新选择')
  })

  it('signs each file only when requested and never polls an archive queue', async () => {
    mount(true)
    await control.startSelection()
    control.selectPage()
    control.submit()
    const worker = TestWorker.current
    expect(worker.postMessage).toHaveBeenCalledWith({ type: 'start', job: { zip: true, files: [expect.objectContaining({ path: '/a' }), expect.objectContaining({ path: '/b' })] } })
    expect(mocks.post).not.toHaveBeenCalled()
    mocks.post.mockResolvedValue(ok({ url: 'temporary' }))
    worker.emit({ type: 'authorize', id: 1, index: 0 })
    await flush()
    expect(mocks.post).toHaveBeenCalledWith(expect.objectContaining({ url: '/api/resources/file/transfer/', query: { path: '/a' } }))
    expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'grant', id: 1, data: { url: 'temporary' } })
    worker.emit({ type: 'authorize', id: 2, index: 0, resume: 'proof' })
    worker.emit({ type: 'progress', data: { index: 1, received: 3, totalReceived: 13 } })
    await flush()
    expect(mocks.post.mock.calls[1][0].query).toEqual({ path: '/a', resume: 'proof' })
    expect(document.body.textContent).toContain('第 2 / 2 个文件')
    expect(document.body.textContent).toContain('13 B / 20 B')
    worker.emit({ type: 'ready', blob: new Blob(['zip']) })
    await flush()
    expect(worker.terminate).toHaveBeenCalledOnce()
    expect(HTMLAnchorElement.prototype.click).toHaveBeenCalledOnce()
    expect(document.body.textContent).toContain('再次保存')
    control.save()
    expect(HTMLAnchorElement.prototype.click).toHaveBeenCalledTimes(2)
    expect(document.body.textContent).toContain('已发起保存')
    await vi.advanceTimersByTimeAsync(60_000)
    expect(URL.revokeObjectURL).toHaveBeenCalledWith('blob:file')
    expect(mocks.get).toHaveBeenCalledOnce()
  })
  it('keeps stats grants out of the download panel', async () => {
    mount(true)
    control.submit(file('a'))
    mocks.post.mockResolvedValueOnce(ok({ stats_token: 'private-token' }))
    TestWorker.current.emit({ type: 'authorize', id: 1, index: 0 })
    await flush()
    expect(description()).toBe(directMessage)
    expect(document.body.textContent).not.toContain('下载时记录 IP')
    expect(document.body.textContent).not.toContain('private-token')
  })
  it('marks an explicit single-file download on initial, refresh and handoff requests', async () => {
    mount()
    control.submit(file('a'))
    const worker = TestWorker.current
    const policy = { relay_min_bps: 200_000, relay_failure_only: false }
    mocks.post.mockResolvedValue(ok(policy))
    const handoff = {
      resume: 'proof', reason: 'slow', trigger_at: 2, trigger_ms: 5000, window_bytes: 2, window_ms: 5000,
    }
    for (const [id, extra] of [{}, { resume: 'proof', refresh: true }, handoff].entries()) {
      worker.emit({ type: 'authorize', id, index: 0, ...extra })
      await flush()
      expect(mocks.post.mock.lastCall![0].query).toEqual({ path: '/a', single: true, ...extra })
      expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'grant', id, data: policy })
    }
  })
  it('allows manual saving if the automatic download fails', async () => {
    mount(true)
    control.submit(file('a'))
    vi.mocked(HTMLAnchorElement.prototype.click).mockImplementationOnce(() => { throw new Error('blocked') })
    TestWorker.current.emit({ type: 'ready', blob: new Blob(['bytes']) })
    await flush()
    expect(control.state.saved).toBe(false)
    expect(document.body.textContent).toContain('保存文件')
    control.save()
    expect(control.state.saved).toBe(true)
  })
  it('changes the marker only on relay bytes and keeps it across ZIP entries until retry', async () => {
    mount(true)
    await control.startSelection()
    control.selectPage()
    control.submit()
    const worker = TestWorker.current
    await flush()
    expect(description()).toBe(directMessage)
    mocks.post.mockResolvedValueOnce(ok({ route: 'r2', url: 'renewed' }))
    worker.emit({ type: 'authorize', id: 1, index: 0, resume: 'proof', refresh: true })
    await flush()
    expect(mocks.post.mock.calls[0][0].query).toEqual({ path: '/a', resume: 'proof', refresh: true })
    expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'grant', id: 1, data: { route: 'r2', url: 'renewed' } })
    expect(description()).toBe(directMessage)
    mocks.post.mockClear()
    const trigger = { stats_token: 'one-file', reason: 'slow', trigger_at: 6, trigger_ms: 5000, window_bytes: 6, window_ms: 5000 }
    mocks.post.mockResolvedValue(ok({ route: 'relay' }))
    worker.emit({ type: 'authorize', id: 2, index: 0, resume: 'proof', ...trigger })
    await flush()
    expect(mocks.post.mock.calls[0][0].query).toEqual({ path: '/a', resume: 'proof', ...trigger })
    expect(description()).toBe(directMessage)
    worker.emit({ type: 'relayed' })
    await flush()
    expect(description()).toBe(relayMessage)
    worker.emit({ type: 'progress', data: { index: 1, received: 0, totalReceived: 10 } })
    await flush()
    expect(description()).toBe(relayMessage)
    worker.emit({ type: 'failed', error: '下载中断' })
    await flush()
    expect(description()).toBe('资料包.zip')
    control.retry()
    worker.emit({ type: 'relayed' })
    await flush()
    expect(description()).toBe(directMessage)
  })
  it('sends a late cancellation report without affecting the next file or waiting for statistics', async () => {
    mount(true)
    control.submit(file('a'))
    const worker = TestWorker.current
    worker.emit({ type: 'relayed' })
    await flush()
    expect(description()).toBe(relayMessage)
    control.state.panel = false
    control.submit(file('b'))
    const report: TransferReport = {
      stats_token: 'one-file', status: 'cancelled', reason: 'slow', direct_bytes: 6, relay_bytes: 1,
      direct_ms: 5000, relay_ms: 100, range_start: 6, resume_at: 6,
    }
    mocks.post.mockRejectedValueOnce(new Error('offline'))
    worker.emit({ type: 'report', data: report })
    worker.emit({ type: 'relayed' })
    worker.emit({ type: 'cancelled' })
    await flush()
    expect(mocks.post).toHaveBeenCalledExactlyOnceWith({
      url: '/api/resources/file/report/', query: report, background: true,
      options: { keepalive: true, referrerPolicy: 'origin', redirect: 'error' },
    })
    expect(description()).toBe(directMessage)
    expect(control.state.error).toBe('')
    expect(mocks.warning).not.toHaveBeenCalled()
    mocks.post.mockReturnValueOnce(new Promise(() => {}))
    TestWorker.current.emit({ type: 'report', data: {
      ...report, stats_token: 'next-file', status: 'complete', reason: null, direct_bytes: 10,
      relay_bytes: 0, relay_ms: 0, range_start: null, resume_at: null,
    } })
    expect(mocks.post).toHaveBeenCalledTimes(2)
    expect(TestWorker.current.terminate).not.toHaveBeenCalled()
    TestWorker.current.emit({ type: 'ready', blob: new Blob(['bytes']) })
    await flush()
    expect(control.state.ready).toBe(true)
    expect(description()).toBe('b')
  })
  it('cancels the unused takeover request when the direct file completes', async () => {
    mount()
    control.submit(file('a'))
    const worker = TestWorker.current
    mocks.post.mockReturnValueOnce(new Promise(() => {}))
    worker.emit({ type: 'authorize', id: 1, index: 0, resume: 'proof' })
    await flush()
    const { signal } = mocks.post.mock.calls[0][0].options
    expect(signal.aborted).toBe(false)
    worker.emit({ type: 'ready', blob: new Blob(['bytes']) })
    expect(HTMLAnchorElement.prototype.click).toHaveBeenCalledOnce()
    expect(signal.aborted).toBe(true)
    expect(control.state.ready).toBe(true)
    expect(worker.terminate).toHaveBeenCalledOnce()
  })
  it('cancels a pending grant on close and ignores late replies after restarting', async () => {
    mount(true)
    control.submit(file('a'))
    const worker = TestWorker.current
    mocks.post.mockReturnValueOnce(new Promise(() => {}))
    worker.emit({ type: 'authorize', id: 0, index: 0 })
    await flush()
    const dialog = document.querySelector<HTMLElement>('[role="dialog"]')!
    dialog.parentElement!.click()
    dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    expect(control.state.panel).toBe(true)
    dialog.querySelector<HTMLButtonElement>('[aria-label="关闭下载窗口"]')!.click()
    await flush()
    expect(document.body.style.overflow).toBe('')
    expect(mocks.post.mock.calls[0][0].options.signal.aborted).toBe(true)
    expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'cancel' })
    control.submit(file('b'))
    worker.emit({ type: 'ready', blob: new Blob(['stale']) })
    expect(HTMLAnchorElement.prototype.click).not.toHaveBeenCalled()
    worker.emit({ type: 'failed', error: 'stale' })
    expect(control.state.filename).toBe('b')
    expect(control.state.error).toBe('')
    TestWorker.current.emit({ type: 'failed', error: '下载中断' })
    expect(control.state.busy).toBe(false)
    control.retry()
    expect(control.state.busy).toBe(true)
    expect(TestWorker.current.postMessage).toHaveBeenCalledWith({ type: 'start', job: { zip: false, files: [expect.objectContaining({ path: '/b' })] } })
  })
  it('uses the authorized native attachment for a large single file without temporary storage', async () => {
    mount()
    mocks.post.mockResolvedValue(ok({ url: '/api/resources/file/?access=signed' }))
    control.submit(file('big', 500 * 1024 ** 2))
    TestWorker.current.emit({ type: 'native' })
    await flush()
    expect(mocks.post.mock.calls[0][0].url).toBe('/api/resources/file/authorize/')
    expect(HTMLAnchorElement.prototype.click).toHaveBeenCalledOnce()
    expect(control.state.saved).toBe(true)
  })
  it('keeps native single downloads available on a browser without response streams', async () => {
    mount()
    vi.stubGlobal('ReadableStream', undefined)
    mocks.post.mockResolvedValue(ok({ url: '/api/resources/file/?access=signed' }))
    control.submit(file('a'))
    await flush()
    expect(HTMLAnchorElement.prototype.click).toHaveBeenCalledOnce()
    control.state.panel = false
    await control.startSelection()
    control.selectPage()
    control.submit()
    expect(control.state.error).toContain('单独下载')
    expect(mocks.post).toHaveBeenCalledOnce()
  })
  it('loads lazily and selects only files on the current page', async () => {
    mount(); expect(mocks.get).not.toHaveBeenCalled()
    await control.startSelection(); control.selectPage()
    expect(control.state.selected.map(f => f.path)).toEqual(['/a', '/b'])
    expect(control.pageSelected).toBe(true)
    control.selectPage(); expect(control.state.selected).toEqual([])
  })
  it('rejects an oversized select-all without silently changing selection', async () => {
    mount(); await control.startSelection(); control.toggle(file('a'))
    entries.value = [file('b'), file('c')]
    control.selectPage()
    expect(control.state.selected.map(f => f.path)).toEqual(['/a'])
    expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining('分批'), { duration: 4000 })
    expect(control.state.error).toBe('')
    control.toggle(file('large', 30))
    expect(control.selectedBytes).toBe(10)
  })
  it('retains selection across pages and explains a reset when changing directory', async () => {
    mount(); await control.startSelection(); control.toggle(file('a'))
    entries.value = [file('b')]; await nextTick()
    expect(control.state.selected).toHaveLength(1)
    control.selectPage(); control.selectPage()
    expect(control.state.selected.map(f => f.path)).toEqual(['/a'])
    context.value = '/next'; await nextTick()
    expect(control.state.selected).toHaveLength(0)
    expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining('已切换目录'))
  })
  it('sends only unchanged matches in the new result page to the ZIP worker', async () => {
    mount(); await control.startSelection()
    control.reconcile(entries.value, false, 'term')
    control.selectPage()
    control.reconcile([file('b')], false, 'term')
    expect(control.state.selected).toHaveLength(2)
    control.reconcile([file('b')], false, 'new term')
    expect(mocks.warning).toHaveBeenCalledWith(expect.stringContaining('/a'))
    control.submit()
    expect(TestWorker.current.postMessage).toHaveBeenCalledWith({
      type: 'start', job: { zip: true, files: [expect.objectContaining({ path: '/b' })] },
    })
  })
})
