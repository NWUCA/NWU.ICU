import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter, RouterView, type Router } from 'vue-router'
import Disk from './Disk.vue'
import { resourcePageUrl, type ResourceContents, type ResourceEntry } from '@/lib/resourceBrowser'
import { captureResourceDocument, resourceDocumentKey } from '@/lib/resourceDocument'
import { observeDirectoryRender } from '@/lib/pagePerformance'

const toast = vi.hoisted(() => ({ warning: vi.fn(), success: vi.fn(), error: vi.fn() }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => toast }))

const folder = (path = '/', readme = '# 目录说明'): ResourceContents => ({
  name: '资料', path, type: 'directory', size: null, modified_at: '2026-09-07T00:00:00Z', readme, readme_warning: '',
  entries: [
    { name: '课程.2026', path: '/课程.2026', type: 'directory', size: null, modified_at: '2026-09-07T00:00:00Z' },
    { name: '试卷 #1%.pdf', path: '/试卷 #1%.pdf', type: 'file', size: 20, modified_at: '2026-09-07T00:00:00Z' },
    { name: 'README.md', path: '/README.md', type: 'file', size: 20, modified_at: '2026-09-07T00:00:00Z' },
  ],
})
const response = (data: ResourceContents) => ({ ok: true, json: async () => ({ contents: data }) })
const searchResponse = (entries: ResourceEntry[], total_count = entries.length) => ({ ok: true, json: async () => ({ contents: { entries, total_count } }) })
const flush = async () => {
  for (let i = 0; i < 20; i++) { await Promise.resolve(); await nextTick() }
  if (host?.querySelector('#resource-readme-content[aria-busy="true"]')) {
    await vi.dynamicImportSettled()
    await nextTick()
  }
}
let app: App
let host: HTMLDivElement
let router: Router
const fetchMock = vi.fn()

function addBootstrap(id: string, data: unknown) {
  const script = document.createElement('script')
  script.id = id
  script.type = 'application/json'
  script.textContent = JSON.stringify(data)
  document.body.appendChild(script)
}

function holdAuthorization() {
  document.cookie = 'csrftoken=test-token; path=/'
  let release!: (response: unknown) => void
  fetchMock.mockReturnValueOnce(new Promise(resolve => { release = resolve }))
  return (url: string) => release({
    status: 200, statusText: 'OK',
    text: async () => JSON.stringify({ errors: [], contents: { url } }),
  })
}

beforeEach(() => {
  Object.values(toast).forEach(mock => mock.mockReset())
  localStorage.removeItem('nwuicu:resource-readme-collapsed')
  fetchMock.mockReset().mockResolvedValue(response(folder()))
  vi.stubGlobal('fetch', fetchMock)
  host = document.createElement('div')
  document.body.appendChild(host)
})
afterEach(() => { app?.unmount(); host.remove(); vi.unstubAllGlobals(); vi.useRealTimers(); vi.restoreAllMocks() })
async function mount(path = '/disk') {
  router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/disk/:path(.*)*', component: Disk },
    { path: '/upload', component: { render: () => null } },
  ] })
  await router.push(path)
  await router.isReady()
  app = createApp({ render: () => h(RouterView) }).use(router)
  const initial = captureResourceDocument()
  if (initial) app.provide(resourceDocumentKey, initial)
  app.mount(host)
  await flush()
}

const button = (label: string) => [...host.querySelectorAll('button')].find(b => b.textContent?.trim() === label)!
const selectPage = () => host.querySelector<HTMLInputElement>('[aria-label="全选本页文件"]')!
async function startBatch(maxBytes = 200 * 1024 ** 2) {
  fetchMock.mockResolvedValueOnce({
    status: 200, statusText: 'OK', headers: new Headers(),
    text: async () => JSON.stringify({ errors: [], contents: {
      max_files: 20, max_bytes: maxBytes, idle_ttl: 1800, queue_limit: 100, anonymous: true,
    } }),
  })
  button('批量下载').click()
  await flush()
}
async function editQuery(value: string) {
  const input = host.querySelector<HTMLInputElement>('input[type="search"]')!
  input.value = value
  input.dispatchEvent(new Event('input'))
  await flush()
}

describe('resource search selections', () => {
  const files: ResourceEntry[] = ['甲组', '乙组'].map(group => ({
    name: '水温记录.csv', path: `/${group}/水温记录.csv`, type: 'file', size: 20, modified_at: '2026-09-07T00:00:00Z',
  }))
  async function selectResults(entries = files, total = entries.length) {
    vi.useFakeTimers()
    fetchMock.mockResolvedValueOnce(response(folder())).mockResolvedValueOnce(searchResponse(entries, total))
    await mount('/disk?q=csv')
    await vi.advanceTimersByTimeAsync(1); await flush()
    await startBatch()
    selectPage().click(); await flush()
    expect(host.textContent).toContain(`已选 ${entries.length} 个`)
  }

  it('keeps same-version selections through sorting, editing a keyword and returning from file details', async () => {
    await selectResults()
    expect([...host.querySelectorAll('.resource-entry input')].map(box => box.getAttribute('aria-label')))
      .toEqual(['选择 水温记录.csv，所在目录 /甲组', '选择 水温记录.csv，所在目录 /乙组'])
    fetchMock.mockClear().mockResolvedValue(searchResponse([...files].reverse()))
    host.querySelector<HTMLButtonElement>('[data-sort="size"]')!.click(); await flush()
    await vi.advanceTimersByTimeAsync(5); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(selectPage().checked).toBe(true)
    await editQuery('.csv')
    expect(host.textContent).toContain('已选 2 个')
    expect(button('打包下载').disabled).toBe(true)
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(selectPage().checked).toBe(true)
    expect(button('打包下载').disabled).toBe(false)

    fetchMock.mockResolvedValueOnce(response({ ...folder(files[0].path), ...files[0] }))
    await router.push(resourcePageUrl(files[0].path)); await flush()
    expect(host.querySelector('[aria-label="文件详情"]')).not.toBeNull()
    expect(host.textContent).not.toContain('已选')
    fetchMock.mockResolvedValueOnce(response(folder()))
    router.back(); await flush()
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(selectPage().checked).toBe(true)
    expect(host.textContent).toContain('已选 2 个')
    expect(toast.warning).not.toHaveBeenCalled()

    fetchMock.mockResolvedValueOnce(searchResponse([files[0], { ...files[1], modified_at: '2026-09-08T00:00:00Z' }]))
    await editQuery('水温')
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(selectPage().indeterminate).toBe(true)
    expect(host.textContent).toContain('已选 1 个')
    expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining(files[1].path))
  })

  it('lists and removes off-page files, then excludes missing matches on a different partial search', async () => {
    await selectResults(files, 201)
    const nextFile = { ...files[0], path: '/丙组/水温记录.csv' }
    fetchMock.mockResolvedValueOnce(searchResponse([nextFile], 201))
    host.querySelector<HTMLButtonElement>('[aria-label="下一页"]')!.click(); await flush()
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(host.textContent).toContain('含其他页 2 个')
    expect(selectPage().checked).toBe(false)
    selectPage().click(); await flush()
    expect(button('打包全部 3 个').disabled).toBe(false)
    host.querySelector<HTMLButtonElement>('button[aria-controls^="archive-selection-"]')!.click(); await flush()
    const list = host.querySelector<HTMLElement>('[aria-label="已选文件"]')!
    expect(list.style.display).not.toBe('none')
    expect(list.textContent).toContain(files[0].path)
    expect(list.textContent).toContain(nextFile.path)
    list.querySelector<HTMLButtonElement>(`[aria-label="移除 ${files[0].path}"]`)!.click(); await flush()
    expect(host.textContent).toContain('含其他页 1 个')
    fetchMock.mockResolvedValueOnce(searchResponse([nextFile], 201))
    await editQuery('记录')
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(selectPage().checked).toBe(true)
    expect(host.textContent).toContain('已选 1 个')
    expect(list.textContent).not.toContain(files[1].path)
    expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining(files[1].path))
  })

  it('does not report zero results or allow a stale batch on search failure and rechecks upon retry', async () => {
    await selectResults()
    fetchMock.mockResolvedValueOnce({ ok: false, status: 503 })
    await editQuery('温度')
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(host.textContent).toContain('搜索暂时不可用')
    expect(host.textContent).toContain('搜索未完成')
    expect(host.textContent).not.toContain('共 0 条搜索结果')
    expect(host.textContent).not.toContain('没有找到匹配的资料')
    expect(button('打包下载').disabled).toBe(true)
    fetchMock.mockResolvedValueOnce(searchResponse([]))
    button('重试搜索').click(); await flush()
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(host.textContent).toContain('共 0 条搜索结果')
    expect(host.textContent).toContain('已选 0 个')
    expect(button('打包下载').disabled).toBe(true)
  })

  it('limits cleared searches to the actual directory and resets when a different directory opens', async () => {
    await selectResults([files[0], folder().entries![1]])
    await editQuery('')
    expect(host.textContent).toContain('已选 1 个')
    expect(selectPage().checked).toBe(true)
    fetchMock.mockResolvedValueOnce(response(folder('/课程.2026')))
    await router.push(resourcePageUrl('/课程.2026')); await flush()
    expect(host.textContent).toContain('已选 0 个')
    expect(button('打包下载').disabled).toBe(true)
  })

  it('downloads the chosen row without opening its details or disturbing the batch', async () => {
    const post = vi.fn()
    vi.stubGlobal('Worker', class { postMessage = post })
    await selectResults()
    for (const batch of [true, false]) {
      if (!batch) { button('取消选择').click(); await flush() }
      const download = host.querySelector<HTMLButtonElement>('[aria-label="下载 水温记录.csv，所在目录 /乙组"]')!
      expect(download.closest('a, label')).toBeNull()
      download.click(); await flush()
      expect(post).toHaveBeenLastCalledWith({
        type: 'start', job: { zip: false, files: [expect.objectContaining({ path: files[1].path })] },
      })
      expect(router.currentRoute.value.fullPath).toBe('/disk?q=csv')
      document.querySelector<HTMLButtonElement>('[aria-label="关闭下载窗口"]')!.click(); await flush()
      if (batch) expect(selectPage().checked).toBe(true)
    }
  })
})

describe('server-paged directories', () => {
  const data = (page: number, names: string[]): ResourceContents => ({
    ...folder('/', ''), page, page_size: 2, total_count: 5, directory_count: 1,
    entries: names.map(name => ({
      name, path: '/' + name, size: 100, type: 'file', modified_at: null,
    })),
  })
  const names = () => [...host.querySelectorAll('.resource-entry-name')].map(a => a.textContent)

  it('uses the document page directly and requests the global order on sort and page changes', async () => {
    const timing = vi.fn()
    const stop = observeDirectoryRender(() => timing)
    try {
      addBootstrap('resource-bootstrap', data(2, ['c', 'b']))
      await mount('/disk?page=2&direction=desc')
      expect(fetchMock).not.toHaveBeenCalled()
      expect(names()).toEqual(['c', 'b'])
      expect(host.textContent).toContain('1 个文件夹 · 4 个文件')
      expect(timing).toHaveBeenCalledWith('bootstrap', expect.any(Number))
      fetchMock.mockResolvedValueOnce(response(data(3, ['a'])))
      host.querySelector<HTMLButtonElement>('[aria-label="下一页"]')!.click(); await flush()
      expect(names()).toEqual(['a'])
      expect(fetchMock.mock.calls[0][0]).toContain('page=3&sort=name&direction=desc&paged=1')
      expect(timing).toHaveBeenCalledWith('api', expect.any(Number))
      fetchMock.mockResolvedValueOnce(response(data(1, ['d', 'a'])))
      host.querySelector<HTMLButtonElement>('[data-sort="size"]')!.click(); await flush()
      expect(fetchMock.mock.calls[1][0]).toContain('page=1&sort=size&direction=desc&paged=1')
      expect(names()).toEqual(['d', 'a'])
    } finally { stop() }
  })

  it('shows the actual page when the server normalizes an out-of-range page number', async () => {
    addBootstrap('resource-bootstrap', data(1, ['first']))
    await mount('/disk?page=1000000000000000')
    expect(host.querySelector('[aria-label="分页"] [aria-current="page"]')?.textContent?.trim()).toBe('1')
    expect(names()).toEqual(['first'])
  })

  it('retains archive selections across pages and rechecks revisions when they reappear', async () => {
    addBootstrap('resource-bootstrap', data(2, ['b', 'c']))
    await mount('/disk?page=2')
    await startBatch()
    selectPage().click(); await flush()
    fetchMock.mockResolvedValueOnce(response(data(3, ['d'])))
    await router.push('/disk?page=3'); await flush()
    expect(host.textContent).toContain('含其他页 2 个')
    expect(toast.warning).not.toHaveBeenCalled()
    const changed = data(2, ['b', 'c'])
    changed.entries![0].revision = 'new'
    fetchMock.mockResolvedValueOnce(response(changed))
    await router.push('/disk?page=2'); await flush()
    expect(host.textContent).toContain('已选 1 个')
    expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining('/b'))
  })

  it.each([1, 2])('keeps only unchanged local files when clearing a search started on directory page %i', async initial => {
    vi.useFakeTimers()
    const first = data(1, ['a.pdf', 'b.pdf'])
    first.entries![0].revision = 'changed'
    const second = data(2, ['c.pdf', 'd.pdf'])
    addBootstrap('resource-bootstrap', initial === 1 ? first : second)
    await mount('/disk?page=' + initial)
    const matches = data(1, ['a.pdf', 'c.pdf']).entries!
    matches.push({ ...matches[1], path: '/other/c.pdf' })
    fetchMock.mockResolvedValueOnce(searchResponse(matches))
    await editQuery('pdf')
    await vi.advanceTimersByTimeAsync(600); await flush()
    await startBatch()
    selectPage().click(); await flush()
    expect(host.textContent).toContain('已选 3 个')
    if (initial !== 1) fetchMock.mockResolvedValueOnce(response(first))
    await editQuery('')
    expect(host.textContent).toContain('已选 1 个')
    expect(host.textContent).toContain('含其他页 1 个')
    expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining('/a.pdf'))
    expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining('/other/c.pdf'))
    fetchMock.mockResolvedValueOnce(response(second))
    await router.push('/disk?page=2'); await flush()
    expect(host.querySelector<HTMLInputElement>('[aria-label="选择 c.pdf"]')!.checked).toBe(true)
  })

  it('cancels a page request when a search begins and restores the correct page after clearing it', async () => {
    vi.useFakeTimers()
    addBootstrap('resource-bootstrap', data(2, ['b', 'c']))
    await mount('/disk?page=2')
    let resolve!: (value: unknown) => void
    fetchMock.mockReturnValueOnce(new Promise(done => { resolve = done }))
    await router.push('/disk?page=3'); await flush()
    expect(host.textContent).toContain('正在加载本页')
    fetchMock.mockResolvedValueOnce(searchResponse(data(1, ['hit']).entries!))
    await editQuery('hit')
    expect(fetchMock.mock.calls[0][1].signal.aborted).toBe(true)
    await vi.advanceTimersByTimeAsync(600); await flush()
    resolve(response(data(3, ['old']))); await flush()
    expect(host.textContent).toContain('hit')
    expect(host.textContent).not.toContain('old')
    fetchMock.mockResolvedValueOnce(response(data(1, ['a'])))
    await editQuery('')
    expect(names()).toEqual(['a'])
    expect(fetchMock.mock.calls[2][0]).toContain('page=1')
  })

  it('defers gated thumbnails until the README is expanded', async () => {
    localStorage.setItem('nwuicu:resource-readme-collapsed', 'true')
    addBootstrap('resource-bootstrap', { ...folder('/', '![图片](a.png)'), download_gate_enabled: true })
    const authorize = holdAuthorization()
    await mount()
    expect(fetchMock).not.toHaveBeenCalled()
    expect(host.querySelector('.resource-readme img')).toBeNull()
    button('展开').click(); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    authorize('/api/resources/file/?access=signed'); await flush()
    expect(host.querySelector('.resource-readme img')?.getAttribute('src')).toContain('thumbnail=1')
  })

  it('allows downloads before the README finishes and ignores late markup from a previous directory', async () => {
    let finish!: (html: string) => void
    const render = vi.fn().mockReturnValueOnce(new Promise<string>(resolve => { finish = resolve }))
      .mockResolvedValueOnce('<h1>新说明</h1>')
    vi.doMock('@/lib/resourceReadme', () => ({ renderResourceReadme: render }))
    const post = vi.fn()
    vi.stubGlobal('Worker', class { postMessage = post })
    try {
      addBootstrap('resource-bootstrap', folder())
      await mount()
      expect(render).toHaveBeenCalledOnce()
      expect(host.querySelectorAll('.resource-entry')).toHaveLength(2)
      host.querySelector<HTMLButtonElement>('[aria-label="下载 试卷 #1%.pdf"]')!.click(); await flush()
      expect(post).toHaveBeenCalledWith(expect.objectContaining({ type: 'start' }))
      document.querySelector<HTMLButtonElement>('[aria-label="关闭下载窗口"]')!.click(); await flush()
      fetchMock.mockResolvedValueOnce(response(folder('/new', '# 新说明')))
      await router.push('/disk/new'); await flush()
      expect(host.querySelector('.resource-readme h1')?.textContent).toBe('新说明')
      finish('<h1>旧说明</h1>'); await flush()
      expect(host.querySelector('.resource-readme h1')?.textContent).toBe('新说明')
    } finally { vi.doUnmock('@/lib/resourceReadme') }
  })

  it('keeps downloads available if the Markdown chunk fails and retries on refresh', async () => {
    vi.doMock('@/lib/resourceReadme', () => { throw new Error('failed chunk') })
    try {
      await mount()
      expect(host.textContent).toContain('目录说明暂时无法显示')
      expect(host.querySelectorAll('.resource-entry')).toHaveLength(2)
    } finally { vi.doUnmock('@/lib/resourceReadme') }
    host.querySelector<HTMLButtonElement>('[aria-label="刷新目录"]')!.click(); await flush()
    expect(host.querySelector('.resource-readme h1')?.textContent).toBe('目录说明')
  })
})

describe('resource browser page', () => {
  it.each(['file', 'directory'] as const)('restores search, sort and page after going back from a %s result', async (type) => {
    vi.useFakeTimers()
    const target = { name: '试卷.pdf', path: '/其他/试卷.pdf', type, size: 20, modified_at: '' }
    fetchMock.mockImplementation(async (url: string) => {
      if (url.startsWith('/api/resources/search/')) return { ok: true, json: async () => ({ contents: { entries: [target], total_count: 201 } }) }
      const path = new URL(url, 'http://localhost').searchParams.get('path') || '/'
      return response(path === target.path ? { ...folder(path), ...target } : folder(path))
    })
    await mount('/disk/课程.2026?q=试卷&sort=size&direction=asc&page=2')
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(host.querySelector<HTMLInputElement>('input[type="search"]')!.value).toBe('试卷')
    expect(host.querySelector('[data-sort="size"]')!.getAttribute('aria-label')).toContain('正序')
    expect(host.querySelector('[aria-label="分页"] [aria-current="page"]')?.getAttribute('aria-label')).toBe('第 2 页')
    host.querySelector<HTMLAnchorElement>(`a[href="${resourcePageUrl(target.path)}"]`)!.click(); await flush()
    expect(router.currentRoute.value.path).toBe(resourcePageUrl(target.path))
    expect(router.currentRoute.value.query.q).toBeUndefined()
    router.back(); await flush()
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(host.querySelector<HTMLInputElement>('input[type="search"]')!.value).toBe('试卷')
    expect(host.querySelector('[data-sort="size"]')!.getAttribute('aria-label')).toContain('正序')
    expect(host.querySelector('[aria-label="分页"] [aria-current="page"]')?.getAttribute('aria-label')).toBe('第 2 页')
    expect(host.querySelector<HTMLAnchorElement>(`a[href="${resourcePageUrl(target.path)}"]`)).not.toBeNull()
    const search = [...fetchMock.mock.calls].reverse().find(([url]) => url.startsWith('/api/resources/search/'))!
    const params = new URL(search[0], 'http://localhost').searchParams
    expect(params.get('page')).toBe('2')
    expect(params.get('direction')).toBe('asc')
  })
  it('records typed searches in the current history entry without one entry per character', async () => {
    await mount()
    await router.push('/disk/课程.2026'); await flush()
    const input = host.querySelector<HTMLInputElement>('input[type="search"]')!
    for (const value of ['高', '高数']) {
      input.value = value; input.dispatchEvent(new Event('input')); await flush()
      expect(router.currentRoute.value.query.q).toBe(value)
    }
    router.back(); await flush()
    expect(router.currentRoute.value.path).toBe('/disk')
    expect(host.querySelector<HTMLInputElement>('input[type="search"]')!.value).toBe('')
  })
  it('waits for an idle interval after typing or backspacing before searching', async () => {
    await mount(); vi.useFakeTimers()
    fetchMock.mockClear().mockResolvedValue({ ok: true, json: async () => ({ contents: { entries: [], total_count: 0 } }) })
    const input = host.querySelector<HTMLInputElement>('[aria-label="全局搜索资料"]')!
    input.value = '高数'; input.dispatchEvent(new Event('input')); await flush()
    await vi.advanceTimersByTimeAsync(400); await flush()
    input.value = '高'; input.dispatchEvent(new Event('input')); await flush()
    await vi.advanceTimersByTimeAsync(599); await flush()
    expect(fetchMock).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(new URL(fetchMock.mock.lastCall![0], 'http://localhost').searchParams.get('q')).toBe('高')
  })
  it('toggles each header direction while keeping directories first', async () => {
    const data = folder()
    data.entries = [
      { name: 'B.pdf', path: '/B.pdf', type: 'file', size: 10, modified_at: '2026-01-03T00:00:00Z' },
      { name: 'A.pdf', path: '/A.pdf', type: 'file', size: 30, modified_at: '2026-01-01T00:00:00Z' },
      { name: 'C.pdf', path: '/C.pdf', type: 'file', size: 20, modified_at: '2026-01-02T00:00:00Z' },
      { name: 'Z', path: '/Z', type: 'directory', size: null, modified_at: '' },
    ]
    fetchMock.mockResolvedValue(response(data))
    await mount()
    const names = () => [...host.querySelectorAll('[aria-label="文件列表"] ul a')].map(a => a.textContent)
    const header = (key: string) => host.querySelector<HTMLButtonElement>(`[data-sort="${key}"]`)!
    expect(host.querySelector('select')).toBeNull()
    expect(names()).toEqual(['Z', 'A.pdf', 'B.pdf', 'C.pdf'])
    header('name').click(); await flush()
    expect(names()).toEqual(['Z', 'C.pdf', 'B.pdf', 'A.pdf'])
    expect(header('name').getAttribute('aria-label')).toContain('倒序')
    header('name').click(); await flush()
    expect(names()).toEqual(['Z', 'A.pdf', 'B.pdf', 'C.pdf'])
    header('modified').click(); await flush()
    expect(names()).toEqual(['Z', 'B.pdf', 'C.pdf', 'A.pdf'])
    header('modified').click(); await flush()
    expect(names()).toEqual(['Z', 'A.pdf', 'C.pdf', 'B.pdf'])
    header('size').click(); await flush()
    expect(names()).toEqual(['Z', 'A.pdf', 'C.pdf', 'B.pdf'])
    header('size').click(); await flush()
    expect(names()).toEqual(['Z', 'B.pdf', 'C.pdf', 'A.pdf'])
  })
  it('sends header direction to global search and resets pagination', async () => {
    await mount(); vi.useFakeTimers()
    fetchMock.mockResolvedValue({ ok: true, json: async () => ({ contents: { entries: [], total_count: 101 } }) })
    const input = host.querySelector<HTMLInputElement>('input[type="search"]')!
    input.value = '试卷'; input.dispatchEvent(new Event('input')); await flush()
    await vi.advanceTimersByTimeAsync(600); await flush()
    host.querySelector<HTMLButtonElement>('[aria-label="下一页"]')!.click(); await flush()
    await vi.advanceTimersByTimeAsync(600); await flush()
    expect(new URL(fetchMock.mock.lastCall![0], 'http://localhost').searchParams.get('page')).toBe('2')
    host.querySelector<HTMLButtonElement>('[data-sort="name"]')!.click(); await flush()
    await vi.advanceTimersByTimeAsync(1); await flush()
    const params = new URL(fetchMock.mock.lastCall![0], 'http://localhost').searchParams
    expect(params.get('page')).toBe('1')
    expect(params.get('sort')).toBe('name')
    expect(params.get('direction')).toBe('desc')
    expect(params.get('clamp_page')).toBe('1')
  })
  it('shows select-all left of the name heading only in batch mode and tracks partial selection', async () => {
    const data = folder()
    data.entries!.push({ name: '第二份.pdf', path: '/第二份.pdf', type: 'file', size: 20, modified_at: '' })
    fetchMock.mockResolvedValue(response(data))
    await mount()
    expect(host.querySelector('[aria-label="全选本页文件"]')).toBeNull()
    await startBatch()
    const selectAll = host.querySelector<HTMLInputElement>('[aria-label="全选本页文件"]')!
    const nameHeading = host.querySelector('[data-sort="name"]')!
    expect(selectAll.compareDocumentPosition(nameHeading) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
    expect(selectAll.closest('[aria-hidden="true"]')).toBeNull()
    host.querySelector<HTMLButtonElement>('[data-sort="name"]')!.click(); await flush()
    expect(selectAll.checked).toBe(false)
    expect(host.textContent).toContain('已选 0 个')
    host.querySelector<HTMLInputElement>('[aria-label="选择 试卷 #1%.pdf"]')!.click()
    await flush()
    expect(selectAll.indeterminate).toBe(true)
    selectAll.click(); await flush()
    expect(selectAll.checked).toBe(true)
    expect(selectAll.indeterminate).toBe(false)
    expect(host.textContent).toContain('已选 2 个')
    selectAll.click(); await flush()
    expect(selectAll.checked).toBe(false)
    expect(host.textContent).toContain('已选 0 个')
    ;[...host.querySelectorAll('button')].find(b => b.textContent === '取消选择')!.click()
    await flush()
    expect(host.querySelector('[aria-label="全选本页文件"]')).toBeNull()
  })
  it('restores a native checkbox when archive size limits reject the file', async () => {
    await mount()
    await startBatch(1)
    const checkbox = host.querySelector<HTMLInputElement>('[aria-label="选择 试卷 #1%.pdf"]')!
    checkbox.click(); await flush()
    expect(checkbox.checked).toBe(false)
    expect(toast.warning).toHaveBeenCalledWith(expect.stringContaining('请分批选择'), { duration: 4000 })
    expect(host.textContent).not.toContain('请分批选择')
    expect(host.textContent).toContain('已选 0 个')
    const selectAll = host.querySelector<HTMLInputElement>('[aria-label="全选本页文件"]')!
    selectAll.click(); await flush()
    expect(selectAll.checked).toBe(false)
    expect(toast.warning).toHaveBeenCalledTimes(2)
    expect(host.textContent).toContain('已选 0 个')
  })
  it('sets distinct file metadata and replaces it when navigating between resources', async () => {
    const path = '/课程/试卷 #1%.pdf'
    fetchMock.mockResolvedValue(response({ ...folder(path), name: '试卷 #1%.pdf', type: 'file', size: 20 }))
    await mount(resourcePageUrl(path))
    expect(document.title).toBe('试卷 #1%.pdf - 课程 - NWU.ICU')
    expect(document.head.querySelector('link[rel="canonical"]')?.getAttribute('href')).toBe('https://nwu.icu' + resourcePageUrl(path))
    fetchMock.mockResolvedValue(response(folder('/课程')))
    await router.push(resourcePageUrl('/课程')); await flush()
    expect(document.title).toBe('资料 - 资料下载 - NWU.ICU')
    expect(document.head.querySelector('meta[name="description"]')?.getAttribute('content')).not.toContain('试卷')
  })
  it('uses the server bootstrap once and still refreshes through the API', async () => {
    addBootstrap('resource-bootstrap', folder())
    await mount()
    expect(fetchMock).not.toHaveBeenCalled()
    expect(document.getElementById('resource-bootstrap')).toBeNull()
    host.querySelector<HTMLButtonElement>('[aria-label="刷新目录"]')!.click(); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })
  it('hydrates a throttled search without sending a duplicate request and allows an explicit retry', async () => {
    vi.useFakeTimers()
    const query = { path: '/', q: '试卷', page: 1, sort: 'name', direction: 'asc' }
    addBootstrap('resource-bootstrap', folder())
    addBootstrap('resource-search-bootstrap', { query, retry_after: 15 })
    await mount('/disk?q=试卷')
    await vi.advanceTimersByTimeAsync(1000); await flush()
    expect(fetchMock).not.toHaveBeenCalled()
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('15 秒后重试')
    fetchMock.mockResolvedValueOnce(new Response(null, { status: 429, headers: { 'Retry-After': '12' } }))
    host.querySelector<HTMLButtonElement>('[role="alert"] button')!.click()
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('12 秒后重试')
  })
  it('keeps the initial search page without a second request and restores the full directory on clear', async () => {
    vi.useFakeTimers()
    const query = { path: '/', q: '试卷', page: 2, sort: 'size', direction: 'asc' }
    const target = { name: '试卷101.pdf', path: '/其他/试卷101.pdf', type: 'file', size: 3, modified_at: null }
    addBootstrap('resource-bootstrap', folder())
    addBootstrap('resource-search-bootstrap', { query, contents: { entries: [target], total_count: 101, page: 2, page_size: 100 } })
    await mount('/disk?q=试卷&page=2&sort=size&direction=asc')
    await vi.advanceTimersByTimeAsync(1000); await flush()
    expect(fetchMock).not.toHaveBeenCalled()
    expect(document.getElementById('resource-search-bootstrap')).toBeNull()
    expect(host.textContent).not.toContain('正在搜索')
    expect(host.textContent).toContain('全局找到 101 项')
    expect(host.querySelectorAll('.resource-entry')).toHaveLength(1)
    expect(host.querySelector('.resource-entry-name')?.textContent).toBe('试卷101.pdf/其他')
    expect(host.querySelector('.resource-entry time')?.textContent).toBe('—')
    expect(host.querySelector('[aria-label="分页"] [aria-current="page"]')?.getAttribute('aria-label')).toBe('第 2 页')
    const input = host.querySelector<HTMLInputElement>('input[type="search"]')!
    input.value = ''; input.dispatchEvent(new Event('input')); await flush()
    expect(host.querySelectorAll('.resource-entry')).toHaveLength(2)
    expect(host.textContent).toContain('试卷 #1%.pdf')
    expect(host.textContent).not.toContain('试卷101.pdf')
    expect(fetchMock).not.toHaveBeenCalled()
  })
  it('ignores stale search data and refreshes the active query, including empty results', async () => {
    vi.useFakeTimers()
    const query = { path: '/', q: '课程', page: 1, sort: 'name', direction: 'desc' }
    addBootstrap('resource-bootstrap', folder())
    addBootstrap('resource-search-bootstrap', { query, contents: { entries: folder().entries, total_count: 3, page: 1, page_size: 100 } })
    const empty = { ok: true, json: async () => ({ contents: { entries: [], total_count: 0 } }) }
    fetchMock.mockResolvedValueOnce(empty)
    await mount('/disk?q=课程')
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(1)
    expect(fetchMock.mock.calls[0][0]).toContain('/api/resources/search/')
    expect(host.textContent).toContain('没有找到匹配的资料')
    expect(document.getElementById('resource-search-bootstrap')).toBeNull()
    fetchMock.mockResolvedValueOnce(response(folder())).mockResolvedValueOnce(empty)
    host.querySelector<HTMLButtonElement>('[aria-label="刷新目录"]')!.click(); await flush()
    await vi.advanceTimersByTimeAsync(1); await flush()
    expect(fetchMock).toHaveBeenCalledTimes(3)
    expect(fetchMock.mock.calls[2][0]).toBe(fetchMock.mock.calls[0][0])
  })
  it.each([true, false])('keeps an early README toggle and scroll when initially collapsed=%s', async (collapsed) => {
    const data = { ...folder('/doc/notes.txt'), type: 'file', name: 'notes.txt', size: 20 }
    host.id = 'app'
    host.innerHTML = `<div class="resource-document">
      <details class="doc-readme" ${collapsed ? 'data-collapsed' : 'open'}><summary>目录说明</summary></details>
    </div>`
    addBootstrap('resource-bootstrap', data)
    const scrollTo = vi.fn()
    vi.stubGlobal('scrollTo', scrollTo)
    vi.stubGlobal('scrollY', 450)
    host.querySelector('details')!.open = collapsed
    await mount('/disk/doc/notes.txt')
    expect(host.querySelector('[aria-controls="resource-readme-content"]')?.getAttribute('aria-expanded')).toBe(String(collapsed))
    expect(localStorage.getItem('nwuicu:resource-readme-collapsed')).toBe(String(!collapsed))
    expect(host.querySelector('[aria-label="文件详情"] + [aria-label="目录说明"]')).not.toBeNull()
    expect(scrollTo).toHaveBeenCalledWith(0, 450)
    expect(fetchMock).not.toHaveBeenCalled()
  })
  it('pages in server name order, clamps stale pages and keeps ties stable after a refresh', async () => {
    const data = folder('/', '')
    data.page_size = 2
    data.entries = ['A', '第2章', '第10章', '资料'].map((name, i) => ({
      name, path: '/' + name, type: 'file', size: i < 2 ? 20 : 10, modified_at: '2026-01-01T00:00:00Z',
    }))
    fetchMock.mockResolvedValue(response(data))
    const names = () => [...host.querySelectorAll('.resource-entry-name')].map(a => a.textContent)
    await mount('/disk?page=2')
    expect(names()).toEqual(['第10章', '资料'])
    await router.push('/disk?direction=desc&page=2'); await flush()
    expect(names()).toEqual(['第2章', 'A'])
    await router.push('/disk?sort=size&direction=asc&page=9999'); await flush()
    expect(names()).toEqual(['A', '第2章'])
    host.querySelector<HTMLButtonElement>('[aria-label="刷新目录"]')!.click(); await flush()
    expect(names()).toEqual(['A', '第2章'])
    await router.push('/disk?sort=modified&page=bad'); await flush()
    expect(names()).toEqual(['A', '第2章'])
  })
  it('does not index errors and clears that instruction after a successful retry', async () => {
    fetchMock.mockResolvedValue({ ok: false, status: 404 })
    await mount('/disk/missing')
    expect(document.head.querySelector('meta[name="robots"]')?.getAttribute('content')).toBe('noindex, follow')
    fetchMock.mockResolvedValue(response(folder('/missing')))
    host.querySelector<HTMLButtonElement>('[aria-label="刷新目录"]')!.click(); await flush()
    expect(document.head.querySelector('meta[name="robots"]')).toBeNull()
  })
  it.each(['network', '503'])('does not mark a temporary %s failure as noindex', async (failure) => {
    if (failure === 'network') fetchMock.mockRejectedValue(new TypeError('Failed to fetch'))
    else fetchMock.mockResolvedValue({ ok: false, status: 503 })
    await mount('/disk/课程')
    expect(host.querySelector('[role="alert"]')).not.toBeNull()
    if (failure === 'network') {
      expect(host.textContent).toContain('网络连接异常，请检查网络后重试')
      expect(host.textContent).not.toContain('Failed to fetch')
    }
    expect(document.head.querySelector('meta[name="robots"]')).toBeNull()
  })
  it.each([true, false])('keeps file content and indexable=%s when an optional image preview fails', async (indexable) => {
    const path = '/课程/图片.png'
    fetchMock.mockResolvedValueOnce(response({ ...folder(path, ''), name: '图片.png', type: 'file', download_gate_enabled: true, indexable }))
      .mockRejectedValue(new TypeError('Failed to fetch'))
    await mount(resourcePageUrl(path))
    expect(host.querySelector('[aria-label="文件详情"]')).not.toBeNull()
    expect(host.querySelector('[role="alert"]')).toBeNull()
    expect(document.title).toBe('图片.png - 课程 - NWU.ICU')
    expect(document.head.querySelector('meta[name="robots"]')?.getAttribute('content') || null).toBe(indexable ? null : 'noindex, follow')
  })
  it('shows a gated directory and README during authorization, then loads only the signed image', async () => {
    addBootstrap('resource-bootstrap', { ...folder('/课程', '说明文字\n\n![插图](image.png)'), download_gate_enabled: true })
    const release = holdAuthorization()
    await mount(resourcePageUrl('/课程'))
    const image = host.querySelector<HTMLImageElement>('.resource-readme img')!
    expect(host.textContent).toContain('说明文字')
    expect(host.textContent).not.toContain('正在加载资料')
    expect(host.querySelectorAll('.resource-entry')).toHaveLength(2)
    expect(image.hasAttribute('src')).toBe(false)
    expect(fetchMock.mock.calls[0][0]).toBe('/api/resources/file/authorize/')
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ path: '/课程/image.png', inline: true })
    release('/api/resources/file/?access=readme')
    await flush()
    expect(image.getAttribute('src')).toBe('/api/resources/file/?access=readme&thumbnail=1')
    expect(host.querySelector('.resource-readme img')).toBe(image)
  })
  it('shows file details and controls while the automatic image preview is waiting for its ticket', async () => {
    addBootstrap('resource-bootstrap', { ...folder('/图.png', ''), name: '图.png', type: 'file', download_gate_enabled: true })
    const release = holdAuthorization()
    await mount(resourcePageUrl('/图.png'))
    const detail = host.querySelector('[aria-label="文件详情"]')!
    expect(detail.textContent).toContain('下载文件')
    expect(detail.textContent).toContain('打开预览')
    expect(detail.querySelector('img')).toBeNull()
    expect(host.textContent).not.toContain('正在加载资料')
    release('/api/resources/file/?access=preview')
    await flush()
    expect(detail.querySelector('img')?.getAttribute('src')).toBe('/api/resources/file/?access=preview&thumbnail=1')
  })
  it('keeps full-resolution previews behind a click when the local thumbnail is missing', async () => {
    addBootstrap('resource-bootstrap', { ...folder('/photo.png', ''), name: 'photo.png', type: 'file' })
    await mount('/disk/photo.png')
    const detail = host.querySelector('[aria-label="文件详情"]')!
    const image = detail.querySelector('img')!
    expect(image.src).toContain('thumbnail=1')
    image.dispatchEvent(new Event('error'))
    await flush()
    expect(detail.querySelector('img')).toBeNull()
    expect(detail.textContent).toContain('暂无缩略图')
    expect(fetchMock).not.toHaveBeenCalled()
  })
  it('links to the file details instead of fetching an original when a README thumbnail is unavailable', async () => {
    addBootstrap('resource-bootstrap', folder('/课程', '![示意图](image.png)'))
    await mount(resourcePageUrl('/课程'))
    host.querySelector('.resource-readme img')!.dispatchEvent(new Event('error'))
    const link = host.querySelector<HTMLAnchorElement>('.resource-readme a')!
    expect(link.textContent).toBe('示意图')
    expect(link.getAttribute('href')).toBe(resourcePageUrl('/课程/image.png'))
    expect(fetchMock).not.toHaveBeenCalled()
  })
  it('aborts old page authorizations and ignores late tickets after navigating to another image', async () => {
    addBootstrap('resource-bootstrap', {
      ...folder('/old.png', '![A](a.png) ![B](b.png)'), name: 'old.png', type: 'file', download_gate_enabled: true,
    })
    const preview = holdAuthorization()
    const readme = holdAuthorization()
    await mount('/disk/old.png')
    expect(fetchMock).toHaveBeenCalledTimes(2)
    fetchMock.mockResolvedValueOnce(response({ ...folder('/new.png', ''), name: 'new.png', type: 'file' }))
    await router.push('/disk/new.png'); await flush()
    const image = host.querySelector<HTMLImageElement>('[aria-label="文件详情"] img')!
    expect(image.src).toContain('new.png')
    for (const [, options] of fetchMock.mock.calls.slice(0, 2)) expect(options.signal.aborted).toBe(true)
    preview('/api/resources/file/?access=old')
    readme('/api/resources/file/?access=old-readme')
    await flush()
    expect(image.src).toContain('new.png')
    expect(fetchMock).toHaveBeenCalledTimes(3)
  })
  it('keeps the directory and README text when a README image cannot be authorized', async () => {
    fetchMock.mockResolvedValueOnce(response({ ...folder('/课程', '说明文字\n\n![插图](image.png)'), download_gate_enabled: true }))
      .mockRejectedValue(new TypeError('Failed to fetch'))
    await mount(resourcePageUrl('/课程'))
    expect(host.querySelector('[aria-label="文件列表"]')).not.toBeNull()
    expect(host.querySelector('[aria-label="目录说明"]')?.textContent).toContain('说明文字')
    expect(host.querySelector('[aria-label="目录说明"] img')?.hasAttribute('src')).toBe(false)
    expect(document.head.querySelector('meta[name="robots"]')).toBeNull()
  })
  it('remembers both collapsed and expanded README preferences across visits', async () => {
    const toggle = () => host.querySelector<HTMLButtonElement>('[aria-controls="resource-readme-content"]')!
    const content = () => host.querySelector<HTMLElement>('#resource-readme-content')!
    await mount()
    expect(toggle().getAttribute('aria-expanded')).toBe('true')
    toggle().click(); await flush()
    expect(content().style.display).toBe('none')
    app.unmount(); await mount('/disk/课程.2026')
    expect(toggle().getAttribute('aria-expanded')).toBe('false')
    expect(content().style.display).toBe('none')
    toggle().click(); await flush()
    app.unmount(); await mount()
    expect(toggle().getAttribute('aria-expanded')).toBe('true')
    expect(content().style.display).not.toBe('none')
  })
  it('keeps README toggling usable when browser storage is unavailable', async () => {
    vi.spyOn(Storage.prototype, 'getItem').mockImplementation(() => { throw new Error('blocked') })
    vi.spyOn(Storage.prototype, 'setItem').mockImplementation(() => { throw new Error('blocked') })
    await mount()
    const toggle = host.querySelector<HTMLButtonElement>('[aria-controls="resource-readme-content"]')!
    expect(toggle.getAttribute('aria-expanded')).toBe('true')
    toggle.click(); await flush()
    expect(toggle.getAttribute('aria-expanded')).toBe('false')
  })
  it('places parsed README before the listing and hides the filename', async () => {
    await mount()
    expect(host.querySelector('[aria-label="目录说明"] h1')?.textContent).toBe('目录说明')
    expect(host.textContent).not.toContain('README.md')
    const readme = host.querySelector('[aria-label="目录说明"]')!
    expect(readme.compareDocumentPosition(host.querySelector('[aria-label="文件列表"]')!) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy()
  })
  it('uses decoded route params exactly once for special filenames', async () => {
    const path = '/试卷 #1%.pdf'
    fetchMock.mockResolvedValue(response({ ...folder(path), name: '试卷 #1%.pdf', type: 'file', size: 20 }))
    await mount(resourcePageUrl(path))
    const request = new URL(fetchMock.mock.calls[0][0], 'http://localhost')
    expect(request.searchParams.get('path')).toBe(path)
    expect(host.querySelector('[aria-label="文件详情"]')?.textContent).toContain('下载文件')
    expect(host.querySelector('[aria-label="文件详情"]')?.textContent).toContain('打开预览')
  })
  it('authorizes a gated preview before opening the signed URL', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const path = '/试卷 #1%.pdf'
    fetchMock
      .mockResolvedValueOnce(response({
        ...folder(path), name: '试卷 #1%.pdf', type: 'file', size: 20, download_gate_enabled: true,
      }))
      .mockResolvedValueOnce({
        status: 200,
        statusText: 'OK',
        text: async () => JSON.stringify({
          message: '', errors: [], contents: { url: '/api/resources/file/?access=signed', expires_in: 600, gate_enabled: true },
        }),
      })
    const preview = { opener: window, location: { href: '' }, close: vi.fn() }
    vi.spyOn(window, 'open').mockReturnValue(preview as unknown as Window)
    await mount(resourcePageUrl(path))

    const previewButton = [...host.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.includes('打开预览'))!
    previewButton.click()
    await flush()

    expect(fetchMock.mock.calls[1][0]).toBe('/api/resources/file/authorize/')
    expect(JSON.parse(fetchMock.mock.calls[1][1].body)).toEqual({ path, inline: true })
    expect(preview.opener).toBeNull()
    expect(preview.location.href).toBe('/api/resources/file/?access=signed')
  })
  it('keeps file details available and closes the blank preview after a failed authorization', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const path = '/课程/试卷.pdf'
    fetchMock
      .mockResolvedValueOnce(response({ ...folder(path, ''), name: '试卷.pdf', type: 'file', size: 20, download_gate_enabled: true }))
      .mockResolvedValueOnce({
        status: 403, statusText: 'Forbidden',
        text: async () => JSON.stringify({ errors: [{ err_msg: '资料授权暂时不可用' }], contents: {} }),
      })
    const failedPreview = { opener: window, location: { href: '' }, close: vi.fn() }
    const retryPreview = { opener: window, location: { href: '' }, close: vi.fn() }
    vi.spyOn(window, 'open').mockReturnValueOnce(failedPreview as unknown as Window).mockReturnValueOnce(retryPreview as unknown as Window)
    await mount(resourcePageUrl(path))
    const previewButton = () => [...host.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent?.includes('打开预览'))!
    previewButton().click(); await flush()
    expect(failedPreview.close).toHaveBeenCalledOnce()
    expect(toast.error).toHaveBeenCalledWith('资料授权暂时不可用')
    expect(host.querySelector('[aria-label="文件详情"]')?.textContent).toContain('试卷.pdf')
    expect(host.querySelector('[role="alert"]')).toBeNull()
    fetchMock.mockResolvedValueOnce({
      status: 200, statusText: 'OK',
      text: async () => JSON.stringify({ errors: [], contents: { url: '/api/resources/file/?access=retry', expires_in: 600, gate_enabled: true } }),
    })
    previewButton().click(); await flush()
    expect(retryPreview.location.href).toBe('/api/resources/file/?access=retry')
    expect(retryPreview.opener).toBeNull()
    expect(retryPreview.close).not.toHaveBeenCalled()
  })
  it.each([true, false])('opens a separate preview page without exposing the file URL (gate=%s)', async gated => {
    vi.stubGlobal('Worker', class {})
    const preview = { opener: window, location: { href: '' }, close: vi.fn() }
    vi.spyOn(window, 'open').mockReturnValue(preview as unknown as Window)
    const path = '/试卷 #1%.pdf'
    fetchMock.mockResolvedValueOnce(response({
      ...folder(path), name: '试卷 #1%.pdf', type: 'file', size: 20, download_gate_enabled: gated,
    }))
    await mount(resourcePageUrl(path))
    button('打开预览').click()
    expect(preview.location.href).toBe(resourcePageUrl(path) + '?preview=1')
    expect(preview.opener).toBeNull()
    expect(fetchMock).toHaveBeenCalledOnce()
  })
  it('skips the README and thumbnail in a full image preview and keeps blocked previews gated', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    vi.stubGlobal('Worker', undefined)
    const path = '/课件.png'
    addBootstrap('resource-bootstrap', {
      ...folder(path), name: '课件.png', type: 'file', size: 20, revision: 'rev', download_gate_enabled: true,
    })
    fetchMock.mockResolvedValueOnce({
      status: 403, statusText: 'Forbidden',
      text: async () => JSON.stringify({ errors: [{ err_msg: '资料授权暂时不可用' }], contents: {} }),
    })
    const loadReadme = vi.fn(() => ({ renderResourceReadme: vi.fn() }))
    vi.doMock('@/lib/resourceReadme', loadReadme)
    try {
      await mount(resourcePageUrl(path) + '?preview=1')
      await vi.dynamicImportSettled()
      expect(loadReadme).not.toHaveBeenCalled()
    } finally { vi.doUnmock('@/lib/resourceReadme') }
    expect(fetchMock).toHaveBeenCalledOnce()
    expect(fetchMock.mock.calls[0][0]).toBe('/api/resources/file/authorize/')
    expect(JSON.parse(fetchMock.mock.calls[0][1].body)).toEqual({ path, inline: true, revision: 'rev' })
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('资料授权暂时不可用')
    expect(host.querySelector('img, iframe')).toBeNull()
    expect(document.head.querySelector('meta[name="robots"]')?.getAttribute('content')).toContain('noindex')
  })
  it.each([true, false])('reports clipboard success=%s in a toast while retaining the file details', async (succeeds) => {
    const writeText = vi.fn()
    if (succeeds) writeText.mockResolvedValue(undefined)
    else writeText.mockRejectedValue(new Error('Clipboard unavailable'))
    vi.stubGlobal('navigator', { clipboard: { writeText } })
    const path = '/课程/试卷.pdf'
    fetchMock.mockResolvedValue(response({ ...folder(path, ''), name: '试卷.pdf', type: 'file', size: 20 }))
    await mount(resourcePageUrl(path))
    ;[...host.querySelectorAll<HTMLButtonElement>('button')].find(button => button.textContent?.includes('复制链接'))!.click()
    await flush()
    expect(writeText).toHaveBeenCalledWith(window.location.href)
    if (succeeds) expect(toast.success).toHaveBeenCalledWith('链接已复制')
    else expect(toast.error).toHaveBeenCalledWith('复制失败，请复制浏览器地址栏中的链接。')
    expect(host.querySelector('[aria-label="文件详情"]')?.textContent).toContain('试卷.pdf')
    expect(host.querySelector('[role="alert"]')).toBeNull()
  })
  it('displays a recoverable missing-path error', async () => {
    fetchMock.mockResolvedValue({ ok: false, status: 404 })
    await mount()
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('这个资料不存在、已移动或无权访问')
    expect(host.querySelector('[aria-label="文件列表"]')).toBeNull()
  })
  it('does not let an old request overwrite a newly navigated directory', async () => {
    let finishOld!: (value: ReturnType<typeof response>) => void
    fetchMock.mockReturnValueOnce(new Promise(resolve => { finishOld = resolve }))
    await mount()
    fetchMock.mockResolvedValue(response(folder('/课程.2026', '# 新目录')))
    await router.push(resourcePageUrl('/课程.2026'))
    await flush()
    finishOld(response(folder('/', '# 旧目录')))
    await flush()
    expect(host.querySelector('[aria-label="目录说明"]')?.textContent).toContain('新目录')
    expect(host.textContent).not.toContain('旧目录')
  })
  it.each(['file', 'directory'] as const)('searches globally and navigates to a %s result', async (type) => {
    await mount('/disk/课程.2026'); vi.useFakeTimers()
    const target = { name: '全局 #1%.pdf', path: '/其他目录/全局 #1%.pdf', type, size: 20, modified_at: '2026-09-07T00:00:00Z' }
    fetchMock.mockResolvedValueOnce({ ok: true, json: async () => ({ contents: { entries: [target], total_count: 1 } }) })
    const input = host.querySelector<HTMLInputElement>('[aria-label="全局搜索资料"]')!
    input.value = '全局'; input.dispatchEvent(new Event('input')); await flush()
    await vi.advanceTimersByTimeAsync(600); await flush()
    const url = new URL(fetchMock.mock.lastCall![0], 'http://localhost')
    expect(url.pathname).toBe('/api/resources/search/')
    expect(url.searchParams.get('path')).toBe('/课程.2026')
    expect(url.searchParams.get('q')).toBe('全局')
    expect(host.textContent).toContain('全局找到 1 项'); expect(host.textContent).toContain('/其他目录')
    fetchMock.mockResolvedValueOnce(response({ ...folder(target.path), ...target }))
    const link = host.querySelector<HTMLAnchorElement>(`a[href="${resourcePageUrl(target.path)}"]`)!
    link.click(); await flush()
    expect(router.currentRoute.value.fullPath).toBe(resourcePageUrl(target.path))
    if (type === 'file') expect(host.querySelector('[aria-label="文件详情"]')).not.toBeNull()
    else expect(host.querySelector<HTMLInputElement>('[aria-label="全局搜索资料"]')!.value).toBe('')
  })
  it('discards a stale global search after the input is cleared', async () => {
    await mount(); vi.useFakeTimers()
    let finish!: (value: unknown) => void
    fetchMock.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    const input = host.querySelector<HTMLInputElement>('input[type="search"]')!
    input.value = '旧搜索'; input.dispatchEvent(new Event('input')); await flush()
    await vi.advanceTimersByTimeAsync(600); await flush()
    input.value = ''; input.dispatchEvent(new Event('input')); await flush()
    finish({ ok: true, json: async () => ({ contents: { entries: [{ ...folder('/旧结果'), name: '旧搜索结果' }], total_count: 1 } }) }); await flush()
    expect(host.textContent).not.toContain('旧搜索结果')
    expect(host.querySelector('[aria-label="文件列表"] ul')?.textContent).toContain('试卷 #1%.pdf')
  })
})
