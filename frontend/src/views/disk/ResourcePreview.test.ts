import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import ResourcePreview from './ResourcePreview.vue'
import { previewMime } from './previewMime'

const post = vi.hoisted(() => vi.fn())
vi.mock('@/lib/requests', () => ({ api: { post } }))
class PreviewWorker {
  static current: PreviewWorker
  constructor() { PreviewWorker.current = this }
  terminate = vi.fn()
  postMessage = vi.fn()
  onmessage = vi.fn()
  async emit(data: unknown) {
    await this.onmessage({ data })
    await nextTick()
  }
}
let app: App
const host = document.createElement('div')
function mount(name = 'a.pdf') {
  const file = { name, path: '/' + name, size: 6, modified_at: null, type: 'file' as const, revision: 'current' }
  app = createApp({ render: () => h(ResourcePreview, { file }) })
  app.mount(host)
  return PreviewWorker.current
}
const create = vi.fn(() => 'blob:preview')
const revoke = vi.fn()
const remove = vi.fn()
beforeEach(() => {
  vi.clearAllMocks()
  vi.stubGlobal('URL', class extends URL {
    static createObjectURL = create
    static revokeObjectURL = revoke
  })
  vi.stubGlobal('Worker', PreviewWorker)
  vi.stubGlobal('navigator', { storage: { getDirectory: async () => ({
    getDirectoryHandle: async () => ({ removeEntry: remove }),
  }) } })
  post.mockResolvedValue({ status: 200, content: { route: 'r2', url: 'https://example.invalid/file' } })
})
afterEach(() => { app.unmount(); vi.unstubAllGlobals() })

describe('resource preview', () => {
  it('uses one download worker for initial, renewed and resumed preview grants and reports', async () => {
    const worker = mount()
    expect(worker.postMessage.mock.calls[0][0]).toMatchObject({ type: 'start', job: { zip: false, files: [{ path: '/a.pdf' }] } })
    const trigger = {
      resume: 'proof', stats_token: 'token', reason: 'slow', trigger_ms: 5000, trigger_at: 2,
      window_bytes: 2, window_ms: 5000,
    }
    for (const [id, extra] of [{}, { resume: 'proof', refresh: true }, trigger].entries()) {
      await worker.emit({ type: 'authorize', id, index: 0, ...extra })
      expect(post.mock.lastCall![0].url).toBe('/api/resources/file/transfer/')
      expect(post.mock.lastCall![0].query).toEqual({ path: '/a.pdf', inline: true, revision: 'current', ...extra })
    }
    await worker.emit({ type: 'progress', data: { received: 2 } })
    expect(host.querySelector('progress')?.value).toBe(2)
    await worker.emit({ type: 'relayed' })
    expect(host.textContent).toContain('服务器')
    const report = { stats_token: 'token', status: 'complete', direct_bytes: 2, relay_bytes: 4 }
    await worker.emit({ type: 'report', data: report })
    expect(post.mock.lastCall![0]).toMatchObject({ url: '/api/resources/file/report/', query: report, background: true })
    await worker.emit({ type: 'ready', blob: new Blob(['abcdef'], { type: 'text/html' }), temporary: 'test.part' })
    expect(create).toHaveBeenCalledWith(expect.objectContaining({ type: 'application/pdf', size: 6 }))
    expect(host.querySelector('iframe')?.src).toBe('blob:preview')
    expect(host.querySelector('a[download]')?.getAttribute('download')).toBe('a.pdf')
    expect(host.innerHTML).not.toContain('example.invalid')
    expect(worker.terminate).toHaveBeenCalledOnce()
    window.dispatchEvent(new PageTransitionEvent('pagehide', { persisted: false }))
    await vi.waitFor(() => expect(remove).toHaveBeenCalledWith('test.part'))
    expect(revoke).toHaveBeenCalledWith('blob:preview')
  })

  it('cancels a pending grant and ignores its late response when the preview closes', async () => {
    const worker = mount()
    let release!: () => void
    post.mockReturnValueOnce(new Promise<void>(resolve => { release = resolve }))
    const pending = worker.emit({ type: 'authorize', id: 1, index: 0 })
    window.dispatchEvent(new PageTransitionEvent('pagehide', { persisted: false }))
    expect(post.mock.lastCall![0].options.signal.aborted).toBe(true)
    release()
    await pending
    expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'cancel' })
    await worker.emit({ type: 'ready', blob: new Blob(['stale']) })
    expect(create).not.toHaveBeenCalled()
  })

  it('does not retry denied grants with an unsigned link', async () => {
    const worker = mount()
    post.mockResolvedValueOnce({ status: 403, errors: [{ err_msg: '没有权限' }] })
    await worker.emit({ type: 'authorize', id: 1, index: 0 })
    expect(worker.postMessage).toHaveBeenLastCalledWith({ type: 'grant', id: 1, error: '没有权限' })
    await worker.emit({ type: 'failed', error: '没有权限' })
    expect(host.querySelector('[role=alert]')?.textContent).toContain('没有权限')
    expect(host.querySelector('iframe')).toBeNull()
    expect(post).toHaveBeenCalledOnce()
  })

  it('reauthorizes manual server preview after a local storage error', async () => {
    const worker = mount()
    await worker.emit({ type: 'failed', error: '临时文件写入失败' })
    post.mockResolvedValueOnce({ status: 403, errors: [{ err_msg: '没有权限' }] })
    const button = [...host.querySelectorAll('button')].find(x => x.textContent === '通过服务器预览')!
    button.click()
    await vi.waitFor(() => expect(host.textContent).toContain('没有权限'))
    expect(post.mock.lastCall![0]).toMatchObject({
      url: '/api/resources/file/authorize/', query: { inline: true, path: '/a.pdf', revision: 'current' },
    })
    expect(post.mock.lastCall![0].options.signal.aborted).toBe(false)
    expect(host.querySelector('iframe')).toBeNull()
  })

  it('renders the image with a controlled MIME and never embeds active content', async () => {
    const worker = mount('photo.JPEG')
    await worker.emit({ type: 'ready', blob: new Blob(['abcdef'], { type: 'image/svg+xml' }) })
    expect(host.querySelector('img')?.src).toBe('blob:preview')
    expect(create).toHaveBeenCalledWith(expect.objectContaining({ type: 'image/jpeg' }))
    expect(previewMime('test.txt')).toBe('text/plain;charset=utf-8')
    for (const name of ['a.html', 'b.svg', 'a.pdf.exe', 'x.constructor']) expect(previewMime(name)).toBeFalsy()
  })
})
