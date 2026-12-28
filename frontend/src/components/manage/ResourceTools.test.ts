import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, ref, type App } from 'vue'
import { createMemoryHistory, createRouter, type Router } from 'vue-router'
import ResourceTools from './ResourceTools.vue'
import { api } from '@/lib/requests'
import type { DownloadMetric, DownloadMetrics } from '@/types/api/resourceTools'

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn() } }))
let app: App, host: HTMLDivElement
let router: Router | undefined
const originalScroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView')
const currentPath = ref('/')
const active = ref(true)
const expired = vi.fn()
const flush = async () => { for (let i = 0; i < 20; i++) { await Promise.resolve(); await nextTick() } }
const settle = async () => { await flush(); await vi.advanceTimersByTimeAsync(50); await flush() }
async function chooseOption(label: string, optionLabel: string) {
  const trigger = host.querySelector<HTMLElement>(`[role="combobox"][aria-label="${label}"]`)!
  trigger.focus(); trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true })); await settle()
  const option = [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find(item => item.textContent?.trim() === optionLabel)!
  expect(option).toBeTruthy()
  option.focus(); option.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); await settle()
}
async function click(label: string) { const button = [...host.querySelectorAll('button')].find(item => item.textContent?.trim() === label); expect(button).toBeTruthy(); button!.click(); await flush() }
async function mount(options: { canManageFiles?: boolean; canReviewUploads?: boolean; active?: boolean } = {}, location?: string) {
  active.value = options.active ?? true
  app = createApp({ render: () => h(ResourceTools, { path: currentPath.value, onSessionExpired: expired, ...options, active: active.value }) })
  if (location) {
    router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/manage/files', component: { render: () => null } }] })
    await router.push(location); await router.isReady(); app.use(router)
  }
  app.mount(host); await flush()
}
beforeEach(() => {
  vi.resetAllMocks(); currentPath.value = '/'; active.value = true; router = undefined
  vi.useFakeTimers()
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  Element.prototype.scrollIntoView = vi.fn()
  host = document.createElement('div'); document.body.append(host)
  vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
    const path = (query as unknown as { path: string } | undefined)?.path || '/'
    if (url.endsWith('/access/')) return { status: 200, content: { path, mode: 'public', effective: 'public', rules: [] } } as never
    if (url === '/api/management/resources/') return { status: 200, content: { path, entries: [] } } as never
    if (url.endsWith('/index/')) return { status: 200, content: { updated_at: '2026-09-07T00:00:00Z', summary: { file_count: 8, directory_count: 2, total_file_size: 1000 } } } as never
    if (url.endsWith('/audit/')) return { status: 200, content: { count: 1, page: 1, results: [{ id: 1, action: 'move', actor: '管理员', path: '/旧.pdf', destination: '/新/旧.pdf', created_at: '2026-09-07T00:00:00Z', detail: {} }] } } as never
    if (url === '/api/management/uploads/blacklist/') return { status: 200, content: { paths: ['/private'] } } as never
    if (url === '/api/management/uploads/directories/') return { status: 200, content: { path, directories: [{ name: 'public', path: '/public' }] } } as never
    return { status: 200, content: { days: 7, total: 3, guest: 2, authenticated: 1,
      unique_ips: 1, unique_users: 1, unique_uas: 1, unknown_ip: 0, unknown_ua: 0, unknown_user: 0,
      ip_locations: { '203.0.113.7': { region: '陕西 西安', isp: '中国电信' } },
      ips: [{ ip_address: '203.0.113.7', count: 3 }], users: [{ user_id: 42, username: '学生', count: 1 }], uas: [{ user_agent: 'ExampleBrowser/1', count: 3 }],
      events: { count: 51, page: 1, page_size: 50, results: [{ id: 1, path: '/资料.pdf', created_at: '2026-09-07T00:00:00Z', authenticated: true, user_id: 42, username: '学生', ip_address: '203.0.113.7', user_agent: 'ExampleBrowser/1' }] },
      daily: [{ date: '2026-09-07', count: 3 }], files: [{ path: '/资料.pdf', count: 3 }] } } as never
  })
})
afterEach(() => {
  app?.unmount(); host.remove()
  if (originalScroll) Object.defineProperty(Element.prototype, 'scrollIntoView', originalScroll)
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView')
  vi.clearAllTimers(); vi.useRealTimers(); vi.unstubAllGlobals()
})
describe('resource maintenance tools', () => {
  it('starts without a maintenance panel or README editor', async () => {
    await mount()
    expect(api.get).not.toHaveBeenCalled()
    expect(host.querySelector('fieldset')).toBeNull()
    expect(document.body.querySelector('[aria-label="目录说明 Markdown"]')).toBeNull()
    expect(host.textContent).not.toContain('添加目录说明')
  })
  it('keeps README creation and editing outside the maintenance menu', async () => {
    await mount()
    expect(host.querySelector('[aria-label="资料维护"]')?.textContent).not.toContain('目录说明')
    expect(host.textContent).not.toContain('添加目录说明')
    expect(document.body.querySelector('[aria-label="目录说明预览"]')).toBeNull()
  })
  it('shows only authorized tools for a review-only administrator', async () => {
    await mount({ canManageFiles: false, canReviewUploads: true })
    expect(host.textContent).toContain('投稿文件夹黑名单')
    expect(host.textContent).not.toContain('访问权限')
    expect(host.textContent).not.toContain('下载测速')
    expect(host.textContent).not.toContain('添加目录说明')
    expect(api.get).not.toHaveBeenCalled()
    await click('投稿文件夹黑名单')
    expect(api.get).toHaveBeenCalledWith({ url: '/api/management/uploads/blacklist/' })
    expect(host.querySelector('[aria-label="禁止投稿的文件夹"]')?.textContent).toContain('/private')
    expect(vi.mocked(api.get).mock.calls.every(([request]) => request.url.startsWith('/api/management/uploads/'))).toBe(true)
  })
  it('updates directory permissions and shows inherited restrictions', async () => {
    await mount(); await click('访问权限')
    await chooseOption('目录规则', '仅登录用户')
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: { effective: 'login' } } as never)
    await click('保存访问权限')
    expect(api.post).toHaveBeenCalledWith({ url: '/api/management/resources/access/', query: { path: '/', mode: 'login' } })
    expect(host.textContent).toContain('子目录不能放宽上级限制')
  })
  it('shows download totals and file ranking and supports audit queries', async () => {
    await mount(); await click('下载统计')
    expect(host.textContent).toContain('游客下载'); expect(host.textContent).toContain('/资料.pdf')
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30 } })
    await click('操作记录'); expect(host.textContent).toContain('/旧.pdf → /新/旧.pdf')
    const search = host.querySelector('input')!; search.value = '管理员'; search.dispatchEvent(new Event('input')); await flush()
    host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true })); await flush()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/audit/', query: { page: 1, action: '', search: '管理员' } })
  })
  it('requests elevation again when maintenance authorization expires', async () => {
    await mount(); vi.mocked(api.get).mockResolvedValueOnce({ status: 403, errors: [{ err_msg: '请验证 Passkey' }] } as never)
    await click('下载统计'); expect(expired).toHaveBeenCalledOnce()
  })
  it('shows IP, user and UA rankings and applies filters to paginated records', async () => {
    await mount(); await click('下载统计')
    expect(host.textContent).toContain('独立 IP'); expect(host.textContent).toContain('登录用户排行')
    expect(host.querySelector('[aria-label="下载记录明细"]')?.textContent).toContain('学生 #42')
    expect(host.querySelector('[aria-label="下载记录明细"]')?.textContent).toContain('ExampleBrowser/1')
    const filter = host.querySelector<HTMLButtonElement>('[aria-label="筛选 IP 203.0.113.7"]')!
    expect(filter.textContent).toBe('203.0.113.7')
    for (const label of ['陕西 西安', '中国电信']) {
      expect(filter.closest('td')?.textContent).toContain(label)
      expect(host.querySelector('[aria-label="下载记录明细"] li')?.textContent).toContain(label)
    }
    filter.click(); await flush()
    const applied = [...host.querySelectorAll('p')].find(p => p.textContent?.includes('当前报表筛选'))
    expect(applied?.textContent).toContain('陕西 西安')
    expect(applied?.textContent).toContain('中国电信')
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30, ip: '203.0.113.7' } })
    host.querySelector<HTMLButtonElement>('[aria-label="下一页"]')!.click(); await flush()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30, ip: '203.0.113.7', page: 2 } })
    ;(host.querySelector('[aria-label="筛选用户 42"]') as HTMLButtonElement).click(); await flush()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30, ip: '203.0.113.7', user_id: 42 } })
    await click('ExampleBrowser/1')
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30, ip: '203.0.113.7', user_id: 42, ua: 'ExampleBrowser/1' } })
    await click('重置筛选')
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30 } })
    expect(host.textContent).not.toContain('当前报表筛选')
  })
  it('looks up the submitted IP spelling even with no matching download records', async () => {
    await mount(); await click('下载统计')
    const address = '2001:0DB8::2'
    const input = host.querySelector<HTMLInputElement>('input[placeholder*="精确匹配"]')!
    input.value = address
    input.dispatchEvent(new Event('input')); await flush()
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: {
      total: 0, guest: 0, authenticated: 0, unique_ips: 0, unique_users: 0, unique_uas: 0,
      ips: [], daily: [], users: [], files: [], uas: [], events: { count: 0, results: [] },
      ip_locations: { [address]: { region: 'Singapore', isp: '' } },
    } } as never)
    await click('筛选统计')
    expect(host.textContent).toContain(address)
    expect(host.textContent).toContain('Singapore')
    expect(host.textContent).toContain('运营商未知')
    expect(host.textContent).not.toContain('陕西 西安')
    expect(host.textContent).not.toContain('中国电信')
  })
  it('retains the last successful report when a filter request fails', async () => {
    await mount(); await click('下载统计')
    vi.mocked(api.get).mockResolvedValueOnce({ status: 400, errors: [{ err_msg: 'IP 地址格式错误' }] } as never)
    ;(host.querySelector('[aria-label="筛选 IP 203.0.113.7"]') as HTMLButtonElement).click(); await flush()
    expect(host.textContent).toContain('IP 地址格式错误'); expect(host.textContent).not.toContain('当前报表筛选')
    expect(host.querySelector('[aria-label="下载记录明细"]')?.textContent).toContain('学生 #42')
  })
  it('changes the statistics range through the shared dropdown while preserving numeric days', async () => {
    await mount(); await click('下载统计')
    const trigger = host.querySelector<HTMLElement>('#resource-statistics-days')!
    trigger.focus(); trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true })); await settle()
    const option = [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find(item => item.textContent?.trim() === '近 90 天')!
    option.focus(); option.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })); await settle()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 90 } })
  })
  it('pushes tool selections while preserving the directory and return URL, and restores them with history', async () => {
    await mount({ canReviewUploads: true }, '/manage/files?path=/课程&next=/admin/&filter=pdf&trash=1')
    await click('访问权限')
    expect(router!.currentRoute.value.query).toEqual({ path: '/课程', next: '/admin/', filter: 'pdf', view: 'maintenance', tool: 'access' })
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('访问权限')
    await click('投稿文件夹黑名单')
    expect(router!.currentRoute.value.query.tool).toBe('blacklist')
    router!.back(); await flush()
    expect(router!.currentRoute.value.query.tool).toBe('access')
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('访问权限')
    router!.back(); await flush()
    expect(router!.currentRoute.value.query.tool).toBeUndefined()
    expect(host.querySelector('fieldset')).toBeNull()
    router!.forward(); await flush()
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('访问权限')
    host.querySelector<HTMLButtonElement>('[aria-label="关闭资料维护"]')!.click(); await flush()
    expect(router!.currentRoute.value.query).toEqual({ path: '/课程', next: '/admin/', filter: 'pdf', view: 'maintenance' })
  })
  it('loads a permitted tool from a deep link without fetching README', async () => {
    await mount({}, '/manage/files?tool=index')
    expect(api.get).toHaveBeenCalledOnce()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/index/' })
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('目录索引')
  })
  it('opens the maintenance menu without loading a default tool', async () => {
    await mount({}, '/manage/files?view=maintenance&path=/课程')
    expect(host.querySelector('[aria-label="资料维护"]')).not.toBeNull()
    expect(host.querySelector('fieldset')).toBeNull()
    expect(api.get).not.toHaveBeenCalled()
  })
  it('does not load a selected tool until maintenance becomes active and uses the latest URL selection', async () => {
    await mount({ active: false }, '/manage/files?view=directory&tool=index')
    expect(host.querySelector('[aria-label="资料维护工具"]')).toBeNull()
    expect(api.get).not.toHaveBeenCalled()
    await router!.push('/manage/files?view=directory&tool=statistics'); await flush()
    expect(api.get).not.toHaveBeenCalled()
    active.value = true; await flush()
    expect(api.get).toHaveBeenCalledOnce()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/statistics/', query: { days: 30 } })
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('下载统计')
    active.value = false; await flush()
    expect(host.querySelector('fieldset')).toBeNull()
    await router!.push('/manage/files?view=maintenance&tool=index'); await flush()
    expect(api.get).toHaveBeenCalledOnce()
    active.value = true; await flush()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/index/' })
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('目录索引')
  })
  it('does not mount or fetch blacklist while maintenance is inactive', async () => {
    await mount({ active: false, canReviewUploads: true }, '/manage/files?tool=blacklist')
    expect(api.get).not.toHaveBeenCalled()
    active.value = true; await flush()
    expect(api.get).toHaveBeenCalledWith({ url: '/api/management/uploads/blacklist/' })
    active.value = false; await flush()
    expect(host.querySelector('[aria-label="禁止投稿的文件夹"]')).toBeNull()
  })
  it('does not follow a pending maintenance request with hidden tool loads', async () => {
    let finish!: (value: never) => void
    vi.mocked(api.get).mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    await mount({}, '/manage/files?view=maintenance&tool=access')
    await router!.push('/manage/files?view=maintenance&tool=index'); await flush()
    active.value = false; await flush()
    finish({ status: 200, content: { path: '/', mode: 'public', effective: 'public', rules: [] } } as never); await flush()
    expect(api.get).toHaveBeenCalledTimes(2)
    expect(host.querySelector('fieldset')).toBeNull()
    active.value = true; await flush()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/index/' })
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('目录索引')
  })
  it.each(['access', 'metrics', 'readme', 'unknown'])('does not request a forbidden or unsupported deep-linked tool %s', async (tool) => {
    await mount({ canManageFiles: false, canReviewUploads: true }, `/manage/files?tool=${tool}`)
    expect(api.get).not.toHaveBeenCalled()
    expect(host.querySelector('fieldset')).toBeNull()
  })
  it('discards a stale panel response and loads the new deep-linked tool after pending work finishes', async () => {
    let finish!: (value: never) => void
    vi.mocked(api.get).mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    await mount({}, '/manage/files?tool=access')
    await router!.push('/manage/files?tool=index'); await flush()
    finish({ status: 200, content: { path: '/', mode: 'public', effective: 'public', rules: [] } } as never); await flush()
    expect(api.get).toHaveBeenLastCalledWith({ url: '/api/management/resources/index/' })
    expect(host.querySelector('[aria-pressed="true"]')?.textContent).toBe('目录索引')
    expect(host.textContent).toContain('索引更新时间')
    expect(host.textContent).not.toContain('当前实际权限')
  })
})

describe('download metrics', () => {
  const url = '/api/management/resources/download-metrics/'
  const client = '2001:db8:1234:5678::1'
  const record: DownloadMetric = {
    started_at: '2026-09-07T00:00:00Z', path: '/课程/讲义.pdf', file_key: 'abcdef012345', client_ip: client,
    size: 1049600, kind: 'download', initial: 'r2', status: 'complete', reason: 'slow',
    direct_bytes: 1024, direct_ms: 2000, direct_bytes_per_sec: 512,
    relay_bytes: 1048576, relay_ms: 500, relay_bytes_per_sec: 2097152,
  }
  const report: DownloadMetrics = {
    enabled: true, retention_days: 30, hours: 24, page: 1, page_size: 20, grants: 21, reports: 20, partial: 0, completed: 19, switched: 1,
    direct_stats: { samples: 20, p10: 0, p50: 2048, p90: 4096 },
    relay_stats: { samples: 1, p10: 2097152, p50: 2097152, p90: 2097152 },
    direct_bytes_per_sec: 1024, relay_bytes_per_sec: 2097152, results: [record],
  }
  const result = (content: DownloadMetrics) => ({ status: 200, content }) as never
  const lastRequest = () => vi.mocked(api.get).mock.calls.at(-1)?.[0]
  const metricRows = () => [...host.querySelectorAll('[aria-label="测速明细"] > ul > li')].map(row => row.textContent)
  it('loads only on selection, shows full IPs, and distinguishes zero speed, missing data and handoff attempts', async () => {
    await mount()
    expect(api.get).not.toHaveBeenCalled()
    vi.mocked(api.get).mockResolvedValueOnce(result({ ...report, results: [
      record,
      { ...record, path: null, client_ip: null, status: null, reason: null, direct_bytes: null, direct_ms: null,
        direct_bytes_per_sec: null, relay_bytes: null, relay_ms: null, relay_bytes_per_sec: null },
      { ...record, status: 'failed', reason: 'connect_error', client_ip: '192.0.2.1', direct_bytes: 0, direct_bytes_per_sec: 0,
        relay_bytes: 0, relay_ms: 0, relay_bytes_per_sec: null },
    ] }))
    await click('下载测速')
    expect(api.get).toHaveBeenCalledOnce()
    expect(lastRequest()).toMatchObject({ url, query: { hours: 24, page: 1 } })
    expect(host.querySelector('dl')?.textContent).toContain('1 KB/s')
    const rows = metricRows()
    for (const label of [client, record.path, '512 B/s', '2 MB/s', '500 ms', '已完成', '直连转中继', '低速']) expect(rows[0]).toContain(label)
    expect(rows[0]).toContain('归属地未知')
    for (const label of [record.file_key, '未上报', '未记录', '—']) expect(rows[1]).toContain(label)
    expect(rows[1]).not.toContain('归属地未知')
    expect(rows[1]).not.toContain('0 B/s')
    for (const label of ['192.0.2.1', '0 B/s', '尝试切换', '连接失败']) expect(rows[2]).toContain(label)
    expect(rows[2]).not.toContain('直连转中继')
  })
  it('highlights per-route medians, distinguishes means and counts progress only once', async () => {
    vi.mocked(api.get).mockResolvedValueOnce(result({ ...report, grants: 22, partial: 1, results: [
      { ...record, size: 4 * 1024, direct_bytes: 1024, relay_bytes: 2048, status: 'progress' },
    ] }))
    await mount(); await click('下载测速')
    const summary = (route: string) => [...host.querySelectorAll(`dl[aria-label="${route}"] > div`)]
      .map(item => [item.querySelector('dt')?.textContent, item.querySelector('dd')?.textContent])
    expect(summary('R2 直连')).toEqual([
      ['R2 直连 P50', '2 KB/s'], ['样本数', '20'], ['P10', '0 B/s'], ['P90', '4 KB/s'], ['均速', '1 KB/s'],
    ])
    expect(summary('中继')).toEqual([
      ['中继 P50', '2 MB/s'], ['样本数', '1'], ['P10', '2 MB/s'], ['P90', '2 MB/s'], ['均速', '2 MB/s'],
    ])
    expect(metricRows()[0]).toContain('仅有进度 · 75%')
    expect(host.textContent).toContain('最终上报 20 次 · 仅有进度 1 次 · 未上报 1 次')
    expect(host.textContent).toContain('已完成 19 次 · 直连转中继 1 次')
  })
  it('labels previews and downloads and keeps the selected kind across other filters and pages', async () => {
    const preview: DownloadMetric = { ...record, initial: 'preview', kind: 'preview' }
    vi.mocked(api.get).mockResolvedValueOnce(result({ ...report, results: [record, preview] }))
      .mockResolvedValue(result({ ...report, results: [preview], ip_locations: { [client]: { region: '上海', isp: '中国移动' } },
        direct_bytes_per_sec: 512 }))
    await mount({}, '/manage/files?view=maintenance&tool=metrics')
    const selected = () => host.querySelector('#metrics-kind')?.textContent?.trim()
    expect(selected()).toBe('全部')
    expect(metricRows()[0]).toContain('普通下载')
    expect(metricRows()[1]).toContain('预览')
    await chooseOption('传输类型', '预览')
    expect(selected()).toBe('预览')
    expect(lastRequest()?.query).toEqual({ hours: 24, page: 1, kind: 'preview' })
    expect(host.querySelector('dl')?.textContent).toContain('512 B/s')
    expect(metricRows()).toHaveLength(1)
    for (const label of ['预览', '512 B/s', '2 MB/s', '直连转中继', '上海', '中国移动']) expect(metricRows()[0]).toContain(label)
    await click(client)
    await click('/课程/讲义.pdf')
    await chooseOption('测速时间范围', '近 6 小时')
    const filters = { hours: 6, network: client, path: record.path }
    expect(lastRequest()?.query).toEqual({ ...filters, kind: 'preview', page: 1 })
    host.querySelector<HTMLButtonElement>('[aria-label="下一页"]')!.click(); await flush()
    expect(lastRequest()?.query).toEqual({ ...filters, kind: 'preview', page: 2 })
    vi.mocked(api.get).mockResolvedValue(result(report))
    await chooseOption('传输类型', '普通下载')
    expect(lastRequest()?.query).toEqual({ ...filters, kind: 'download', page: 1 })
    expect(metricRows()[0]).toContain('普通下载')
    expect(metricRows()[0]).not.toContain('预览')
    await chooseOption('传输类型', '全部')
    expect(lastRequest()?.query).toEqual({ ...filters, page: 1 })
    await chooseOption('传输类型', '普通下载')
    await click('重置')
    expect(selected()).toBe('全部')
    expect(lastRequest()?.query).toEqual({ hours: 24, page: 1 })
    expect(router!.currentRoute.value.query).toEqual({ view: 'maintenance', tool: 'metrics' })
  })
  it('shows the available details for each IP and skips location for a CIDR filter', async () => {
    const subnet = '2001:db8::/32'
    vi.mocked(api.get).mockResolvedValue(result({
      ...report, ip_locations: {
        [client]: { region: '上海', isp: '中国移动' },
        '192.0.2.1': { region: ' ', isp: '校园网' },
        [subnet]: { region: '忽略网段', isp: '忽略运营商' },
      },
      results: [record, { ...record, client_ip: '192.0.2.1' }, { ...record, client_ip: '203.0.113.1' }],
    }))
    await mount(); await click('下载测速')
    const rows = metricRows()
    expect(rows[0]).toContain('上海')
    expect(rows[0]).toContain('中国移动')
    expect(rows[1]).toContain('归属地未知')
    expect(rows[1]).toContain('校园网')
    expect(rows[2]).toContain('归属地未知')
    expect(rows[2]).toContain('运营商未知')
    await click(client)
    const applied = () => [...host.querySelectorAll('p')].find(p => p.textContent?.includes('当前结果'))?.textContent
    expect(applied()).toContain('上海')
    expect(applied()).toContain('中国移动')
    const network = host.querySelector<HTMLInputElement>('input[type="search"]')!
    network.value = subnet
    network.dispatchEvent(new Event('input')); await flush()
    expect(applied()).toContain('上海')
    await click('查询')
    expect(applied()).toContain(subnet)
    expect(applied()).not.toMatch(/上海|中国移动|忽略|未知/)
    expect(api.get).toHaveBeenCalledTimes(3)
  })
  it('filters by IP, network, time and path and paginates without writing them into the page URL', async () => {
    vi.mocked(api.get).mockResolvedValue(result(report))
    await mount({}, '/manage/files?view=maintenance&tool=metrics')
    await click(client)
    expect(lastRequest()?.query).toEqual({ hours: 24, page: 1, network: client })
    await click('/课程/讲义.pdf')
    const network = host.querySelector<HTMLInputElement>('input[type="search"]')!
    network.value = '2001:db8::/32'
    network.dispatchEvent(new Event('input')); await flush()
    await click('查询')
    await chooseOption('测速时间范围', '近 30 天')
    const filters = { hours: 720, network: '2001:db8::/32', path: record.path }
    expect(lastRequest()?.query).toEqual({ ...filters, page: 1 })
    host.querySelector<HTMLButtonElement>('[aria-label="下一页"]')!.click(); await flush()
    expect(lastRequest()?.query).toEqual({ ...filters, page: 2 })
    expect(router!.currentRoute.value.query).toEqual({ view: 'maintenance', tool: 'metrics' })
    await click('重置')
    expect(lastRequest()?.query).toEqual({ hours: 24, page: 1 })
  })
  it.each([1, 2, 7, 10, 30, 120])('caps the time menu at the configured %i days, without duplicates', async days => {
    vi.mocked(api.get).mockResolvedValue(result({ ...report, retention_days: days }))
    await mount(); await click('下载测速')
    expect(host.textContent).toContain(`测速记录保留 ${days} 天`)
    const trigger = host.querySelector<HTMLElement>('#metrics-hours')!
    trigger.focus()
    trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
    await settle()
    const options = [...document.querySelectorAll<HTMLElement>('[role="option"]')]
    const labels = options.map(item => item.textContent?.trim())
    expect(labels.at(-1)).toBe(days === 1 ? '近 24 小时' : `近 ${days} 天`)
    expect(new Set(labels).size).toBe(labels.length)
    expect(labels.includes('近 7 天')).toBe(days >= 7)
    expect(labels.includes('近 30 天')).toBe(days >= 30)
    if (days > 1) {
      const last = options.at(-1)!
      last.focus()
      last.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
      await settle()
    }
    expect(lastRequest()?.query).toEqual({ hours: days * 24, page: 1 })
  })
  it('separates an empty window from disabled collection', async () => {
    const empty = { samples: 0, p10: null, p50: null, p90: null }
    vi.mocked(api.get).mockResolvedValueOnce(result({ ...report, grants: 0, reports: 0, switched: 0, completed: 0,
      direct_stats: empty, relay_stats: empty,
      direct_bytes_per_sec: null, relay_bytes_per_sec: null, results: [] }))
    await mount(); await click('下载测速')
    expect([...host.querySelectorAll('dl dd')].map(el => el.textContent)).toEqual(['—', '0', '—', '—', '—', '—', '0', '—', '—', '—'])
    expect(host.textContent).toContain('没有匹配的下载测速记录')
    vi.mocked(api.get).mockResolvedValueOnce(result({ enabled: false }))
    await click('刷新')
    expect(host.textContent).toContain('下载测速未启用')
    expect(host.querySelector('[aria-label="测速明细"]')).toBeNull()
  })
  it('retains results on validation errors but removes IPs when authorization expires', async () => {
    vi.mocked(api.get).mockResolvedValueOnce(result(report))
    await mount(); await click('下载测速')
    vi.mocked(api.get).mockResolvedValueOnce({ status: 400, errors: [{ err_msg: '网段无效' }] } as never)
    await click('刷新')
    expect(host.querySelector('[role="alert"]')?.textContent).toBe('网段无效')
    expect(host.textContent).toContain(client)
    vi.mocked(api.get).mockResolvedValueOnce({ status: 403 } as never)
    await click('刷新')
    expect(expired).toHaveBeenCalledOnce()
    expect(host.textContent).not.toContain(client)
  })
  it('aborts in-flight queries when leaving the tab', async () => {
    vi.mocked(api.get).mockReturnValueOnce(new Promise(() => {}))
    await mount(); await click('下载测速')
    const signal = lastRequest()?.options?.signal
    await click('目录索引')
    expect(signal?.aborted).toBe(true)
    expect(host.textContent).toContain('索引更新时间')
  })
})
