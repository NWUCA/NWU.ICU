import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter, type Router } from 'vue-router'
import SearchComponent from './Search.vue'
import { api } from '@/lib/requests'
import { resourcePageUrl } from '@/lib/resourcePageUrl'
import { setRequestIdentity } from '@/lib/requestIdentity'

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn() } }))
vi.mock('marked', () => { throw new Error('Global search must not load the Markdown renderer') })
const form = vi.hoisted(() => ({ login: vi.fn(), error: vi.fn(), load: vi.fn() }))
vi.mock('@/lib/logins', () => ({ checkLoginStatus: form.login }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: form.error }) }))
vi.mock('../courseReview/course/AddCourseModal.vue', () => {
  form.load()
  throw new Error('Course form chunk unavailable')
})
let app: App, host: HTMLDivElement, router: Router
const close = vi.fn()
const flush = async () => { for (let i = 0; i < 15; i++) { await Promise.resolve(); await nextTick() } }
async function mount(path = '/disk/课程') {
  router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/disk/:path(.*)*', name: 'disk', component: { render: () => null } },
    { path: '/', name: 'home', component: { render: () => null } },
    { path: '/review/course/:id', name: 'courseReviewItem', component: { render: () => null } },
    { path: '/review/teacher/:id', name: 'teacherReviewItem', component: { render: () => null } },
  ] })
  await router.push(path); await router.isReady()
  app = createApp({ render: () => h(SearchComponent, { onClose: close }) }).use(router)
  app.mount(host); await flush()
}
async function submit(keyword = '资料') {
  const input = host.querySelector('input')!
  input.value = keyword; input.dispatchEvent(new Event('input')); await flush()
  host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true })); await flush()
}
beforeEach(() => {
  vi.useFakeTimers(); vi.resetAllMocks(); host = document.createElement('div'); document.body.append(host)
  vi.mocked(api.post).mockResolvedValue({ status: 200, content: { search_result: [], total_pages: 0 } } as never)
})
afterEach(() => { app?.unmount(); host.remove(); vi.clearAllTimers(); vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals() })
describe('navbar resource search', () => {
  it.each(['file', 'directory'] as const)('opens a %s in the current tab and closes the search modal', async (type) => {
    const path = '/其他/资料 #1%.docx'
    vi.mocked(api.get).mockResolvedValue({ status: 200, content: { entries: [{ name: '资料 #1%.docx', path, type, size: 12 }], page: 1, page_size: 100, total_count: 1 } } as never)
    await mount()
    if (type === 'directory') {
      host.querySelectorAll<HTMLButtonElement>('[aria-label="资源类型"] button')[1].click(); await flush()
    }
    await submit()
    expect(api.get).toHaveBeenCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/resources/search/', query: { q: '资料', path: '/课程', page: 1, type } })
    expect(api.post).not.toHaveBeenCalled()
    const link = host.querySelector<HTMLAnchorElement>(`a[href="${resourcePageUrl(path)}"]`)!
    expect(link).not.toBeNull(); expect(link.hasAttribute('target')).toBe(false)
    expect(link.textContent).toContain('资料 #1%.docx')
    expect(link.querySelector('p')?.textContent).toBe('所在目录：/其他')
    link.querySelector('p')!.click(); await flush()
    expect(router.currentRoute.value.fullPath).toBe(resourcePageUrl(path))
    expect(close).toHaveBeenCalledOnce()
  })
  it('uses the current file as search context and preserves server result order', async () => {
    vi.mocked(api.get).mockResolvedValue({ status: 200, content: { entries: [
      { name: '本目录文件', path: '/课程/本目录文件', type: 'file', size: 1 },
      { name: '其他文件', path: '/其他文件', type: 'file', size: 1 },
    ], page: 1, page_size: 100, total_count: 2 } } as never)
    await mount('/disk/课程/文件.docx'); await submit()
    expect(api.get).toHaveBeenLastCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/resources/search/', query: { q: '资料', path: '/课程/文件.docx', page: 1, type: 'file' } })
    expect([...host.querySelectorAll('a')].map(link => link.getAttribute('href'))).toEqual([resourcePageUrl('/课程/本目录文件'), resourcePageUrl('/其他文件')])
  })
  it('keeps other search categories and uses root context outside resource pages', async () => {
    await mount('/'); await submit('高数')
    expect(host.querySelector('[aria-label="资源类型"]')).toBeNull()
    expect(api.post).toHaveBeenCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/search/', query: { keyword: '高数', type: 'course', current_page: 1, page_size: 10 } })
    vi.mocked(api.get).mockResolvedValue({ status: 200, content: { entries: [], page: 1, page_size: 100, total_count: 0 } } as never)
    const resourceTab = [...host.querySelectorAll('button')].find(button => button.textContent?.trim() === '资源')!
    resourceTab.click(); await flush()
    expect(api.get).toHaveBeenLastCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/resources/search/', query: { q: '高数', path: '/', page: 1, type: 'file' } })
  })
  it('switches resource types with the same keyword and ignores late results from the previous type', async () => {
    let finishFiles!: (value: never) => void
    vi.mocked(api.get).mockImplementationOnce(() => new Promise(resolve => { finishFiles = resolve }))
    await mount(); await submit('课程')
    vi.mocked(api.get).mockResolvedValue({ status: 200, content: { entries: [{ name: '课程文件夹', path: '/课程文件夹', type: 'directory' }], page: 1, page_size: 100, total_count: 1 } } as never)
    const kinds = host.querySelectorAll<HTMLButtonElement>('[aria-label="资源类型"] button')
    expect(kinds[0].getAttribute('aria-pressed')).toBe('true')
    kinds[1].click(); await flush()
    expect(vi.mocked(api.get).mock.calls[0][0].options?.signal?.aborted).toBe(true)
    expect(api.get).toHaveBeenLastCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/resources/search/', query: { q: '课程', path: '/课程', page: 1, type: 'directory' } })
    expect(kinds[1].getAttribute('aria-pressed')).toBe('true')
    finishFiles({ status: 200, content: { entries: [{ name: '课程旧文件', path: '/课程旧文件', type: 'file' }], page: 1, page_size: 100, total_count: 1 } } as never)
    await flush()
    expect([...host.querySelectorAll('a')].map(link => link.querySelector('span')?.textContent)).toEqual(['课程文件夹'])
  })
})

const course = {
  id: 42, name: '数学分析', teacher: '李老师', classification: '必修', school: '数学学院', semester: '2025 春',
  rating: { average_rating: 4.5, normalized_rating: 0.9 }, like: { like: 3, dislike: 0 },
  review_count: 2, latest_review_time: null,
}
const searchResponse = (search_result: unknown[], total_pages = 1, current_page = 1) => ({
  status: 200, content: { search_result, total_pages, current_page, has_next: total_pages > current_page, has_previous: current_page > 1, total_count: search_result.length },
})
const button = (label: string) => [...host.querySelectorAll<HTMLButtonElement>('button')]
  .find(candidate => candidate.textContent?.trim() === label)!
const input = async (value: string) => {
  const target = host.querySelector<HTMLInputElement>('[aria-label="搜索关键词"]')!
  target.value = value
  target.dispatchEvent(new Event('input', { bubbles: true }))
  await flush()
}
const scrollToEnd = async () => {
  const region = host.querySelector<HTMLElement>('[aria-label="搜索结果"]')!
  Object.defineProperties(region, { scrollTop: { configurable: true, writable: true, value: 80 }, scrollHeight: { configurable: true, value: 100 }, clientHeight: { configurable: true, value: 20 } })
  region.dispatchEvent(new Event('scroll'))
  await flush()
}

describe('global search interactions', () => {
  async function reopen(path: string) {
    app.unmount()
    await router.push(path)
    app = createApp(SearchComponent).use(router)
    app.mount(host)
    await flush()
    return host.querySelector('input')?.value
  }

  it('loads the creation form only after login and keeps search usable if the chunk fails', async () => {
    await mount('/')
    await submit('数学')
    form.login.mockResolvedValueOnce(false).mockResolvedValueOnce(true)
    button('添加新课程').click()
    await flush()
    await vi.dynamicImportSettled()
    expect(form.load).not.toHaveBeenCalled()
    expect(form.error).toHaveBeenCalledWith('请先登录后再添加课程')
    button('添加新课程').click()
    await flush()
    await vi.dynamicImportSettled()
    expect(form.load).toHaveBeenCalledOnce()
    expect(form.error).toHaveBeenCalledWith('课程表单加载失败，请重试')
    expect(button('添加新课程').disabled).toBe(false)
    expect(host.querySelector('input')?.disabled).toBe(false)
    expect(host.querySelector('input')?.value).toBe('数学')
  })

  it('keeps independent searches when briefly opening the dialog elsewhere and clears only the edited source', async () => {
    vi.mocked(api.post).mockResolvedValue(searchResponse([course]) as never)
    await mount('/')
    await submit('数学')
    host.querySelector('a')!.click()
    await flush()
    expect(await reopen('/review/course/42')).toBe('')
    expect(await reopen('/')).toBe('数学')
    expect(await reopen('/review/course/42')).toBe('')
    await submit('分析')
    host.querySelector('a')!.click()
    await flush()
    expect(await reopen('/')).toBe('数学')
    await input('')
    expect(await reopen('/')).toBe('')
    expect(await reopen('/review/course/42')).toBe('分析')
  })

  it('forgets all sources across account transitions, including a return to the original identity', async () => {
    setRequestIdentity(0)
    vi.mocked(api.post).mockResolvedValue(searchResponse([course]) as never)
    await mount('/')
    await submit('数学')
    host.querySelector('a')!.click()
    await flush()
    setRequestIdentity(7)
    setRequestIdentity(0)
    expect(await reopen('/')).toBe('')
    expect(api.post).toHaveBeenCalledOnce()
  })

  it('restores the search and refreshes results after returning to its source', async () => {
    vi.mocked(api.post).mockResolvedValueOnce(searchResponse([course]) as never)
      .mockResolvedValueOnce(searchResponse([{ ...course, name: '更新后的标题' }]) as never)
    await mount('/')
    await submit('数学')
    const field = host.querySelector<HTMLInputElement>('input')!
    field.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true }))
    expect(document.activeElement).toBe(host.querySelector('a'))
    host.querySelector('a')!.click()
    await flush()
    app.unmount()
    await router.push('/')
    app = createApp(SearchComponent).use(router)
    app.mount(host)
    await flush()
    expect(host.querySelector('input')?.value).toBe('数学')
    expect(host.textContent).toContain('更新后的标题')
  })

  it('refreshes only the selected page, preserves the selected row offset and can load both neighbors', async () => {
    const pageResponse = (page: number, title: string) => searchResponse(
      Array.from({ length: 10 }, (_, index) => ({ ...course, id: (page - 1) * 10 + index + 1, name: title })), 12, page,
    )
    for (let page = 1; page <= 8; page++) {
      vi.mocked(api.post).mockResolvedValueOnce(pageResponse(page, '旧标题') as never)
    }
    vi.mocked(api.post)
      .mockResolvedValueOnce(pageResponse(6, '新标题') as never)
      .mockResolvedValueOnce(pageResponse(5, '前一页') as never)
      .mockResolvedValueOnce(pageResponse(7, '后一页') as never)
    await mount('/')
    await submit('数学')
    for (let page = 2; page <= 8; page++) await scrollToEnd()
    const panel = () => host.querySelector<HTMLElement>('[aria-label="搜索结果"]')!
    const selected = () => host.querySelector<HTMLAnchorElement>('a[href="/review/course/56"]')!
    const geometry = vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (this: HTMLElement) {
      if (this.tagName !== 'ARTICLE') return new DOMRect()
      const index = [...panel().querySelectorAll('article')].indexOf(this)
      const header = panel().firstElementChild?.tagName === 'BUTTON' ? 40 : 0
      return new DOMRect(0, header + index * 100 - panel().scrollTop, 100, 100)
    })
    try {
      panel().scrollTop = 5460
      expect(selected().closest('article')!.getBoundingClientRect().top).toBe(40)
      selected().click()
      await flush()
      expect(await reopen('/')).toBe('数学')
      panel().dispatchEvent(new Event('scroll'))
      await flush()
      expect(api.post).toHaveBeenCalledTimes(9)
      expect(selected().textContent).toContain('新标题')
      expect(host.textContent).not.toContain('旧标题')
      expect(selected().closest('article')!.getBoundingClientRect().top).toBe(40)
      button('加载上一页').click()
      await flush()
      expect(selected().closest('article')!.getBoundingClientRect().top).toBe(40)
      await scrollToEnd()
      expect(vi.mocked(api.post).mock.calls.slice(8).map(([arg]) => arg.query))
        .toEqual([6, 5, 7].map(current_page => expect.objectContaining({ current_page })))
      const links = host.querySelectorAll('article a')
      expect(links).toHaveLength(30)
      expect(links[0].textContent).toContain('前一页')
      expect(links[29].textContent).toContain('后一页')
    } finally {
      geometry.mockRestore()
    }
  })

  it('restores the target resource page with server clamping when the old page disappears', async () => {
    const response = (name: string, page: number, total_count: number) => ({ status: 200, content: {
      entries: [{ name, path: '/' + name, type: 'file', size: 10 }], page, page_size: 100, total_count,
    } })
    vi.mocked(api.get)
      .mockResolvedValueOnce(response('资料一', 1, 101) as never)
      .mockResolvedValueOnce(response('资料二', 2, 101) as never)
      .mockResolvedValueOnce(response('新资料', 1, 1) as never)
    await mount('/disk')
    await submit()
    await scrollToEnd()
    host.querySelectorAll('a')[1].click()
    await flush()
    await reopen('/disk')
    expect(api.get).toHaveBeenCalledTimes(3)
    expect(vi.mocked(api.get).mock.calls[2][0].query).toMatchObject({ page: 2, clamp_page: true })
    expect(host.querySelector('a')?.textContent).toContain('新资料')
    expect(host.textContent).not.toContain('加载上一页')
  })

  it('keeps fresh rows and their new page when prepending, dropping pages that no longer exist', async () => {
    const row = (id: number, name: string) => ({ ...course, id, name })
    const middle = searchResponse([row(2, '旧标题'), row(3, '保留')], 3, 2)
    const updated = searchResponse([row(2, '已更新'), row(4, '相邻')], 2, 1)
    vi.mocked(api.post)
      .mockResolvedValueOnce(searchResponse([row(1, '第一页')], 3) as never)
      .mockResolvedValueOnce(middle as never).mockResolvedValueOnce(middle as never)
      .mockResolvedValueOnce(searchResponse([row(5, '已删除')], 3, 3) as never)
      .mockResolvedValueOnce(updated as never).mockResolvedValueOnce(updated as never)
    await mount('/')
    await submit('数学')
    await scrollToEnd()
    host.querySelectorAll('a')[1].click()
    await flush()
    await reopen('/')
    const arrow = (key: string) => document.activeElement!.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }))
    const links = () => host.querySelectorAll('a')
    const previous = button('加载上一页')
    previous.focus()
    arrow('ArrowUp')
    expect(document.activeElement).toBe(host.querySelector('input'))
    previous.focus()
    arrow('ArrowDown')
    expect(document.activeElement).toBe(links()[0])
    const next = button('加载下一页')
    next.focus()
    arrow('ArrowDown')
    expect(document.activeElement).toBe(next)
    arrow('ArrowUp')
    expect(document.activeElement).toBe(links()[1])
    arrow('ArrowDown')
    next.click()
    await flush()
    expect(document.activeElement).toBe(links()[2])
    previous.focus()
    previous.click()
    await flush()
    expect([...links()].map(link => link.textContent)).toEqual(['已更新', '相邻', '保留'])
    expect(document.activeElement).toBe(links()[1])
    expect(host.textContent).not.toContain('加载下一页')
    links()[0].click()
    await flush()
    await reopen('/')
    expect(vi.mocked(api.post).mock.calls.at(-1)?.[0].query).toMatchObject({ current_page: 1 })
  })

  it('does not steal focus if the user moves away before the next page arrives', async () => {
    let finish!: (result: never) => void
    vi.mocked(api.post).mockResolvedValueOnce(searchResponse([course], 2) as never)
      .mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    await mount('/')
    await submit('数学')
    const next = button('加载下一页')
    next.focus()
    next.click()
    await flush()
    expect(document.activeElement).toBe(next)
    const field = host.querySelector('input')!
    field.focus()
    finish(searchResponse([{ ...course, id: 43 }], 2, 2) as never)
    await flush()
    expect(host.querySelectorAll('a')).toHaveLength(2)
    expect(document.activeElement).toBe(field)
  })

  it('searches and cancels superseded requests without AbortSignal.any', async () => {
    vi.stubGlobal('AbortSignal', { timeout: AbortSignal.timeout })
    vi.mocked(api.post).mockImplementationOnce(() => new Promise(() => {}))
      .mockResolvedValueOnce(searchResponse([course]) as never)
    await mount('/')
    await submit('线性代数')
    const initial = vi.mocked(api.post).mock.calls[0][0].options?.signal
    expect(initial?.aborted).toBe(false)
    await submit('数学')
    expect(initial?.aborted).toBe(true)
    expect(host.querySelector('a[href="/review/course/42"]')).not.toBeNull()
    expect(host.textContent).not.toContain('搜索中')
  })

  it('clears the loading state and allows retry when signal setup throws', async () => {
    vi.spyOn(AbortSignal, 'any').mockImplementationOnce(() => { throw new Error('请求初始化失败') })
    vi.mocked(api.post).mockResolvedValueOnce(searchResponse([course]) as never)
    await mount('/')
    await submit('数学')
    expect(api.post).not.toHaveBeenCalled()
    expect(host.textContent).not.toContain('搜索中')
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('请求初始化失败')
    button('重新搜索').click()
    await flush()
    expect(host.querySelector('a[href="/review/course/42"]')).not.toBeNull()
  })

  it('aborts changing and closing searches, even when their responses arrive out of order', async () => {
    let finishCourse!: (value: never) => void
    let finishFiles!: (value: never) => void
    vi.mocked(api.post).mockImplementationOnce(() => new Promise(resolve => { finishCourse = resolve }))
    vi.mocked(api.get).mockImplementationOnce(() => new Promise(resolve => { finishFiles = resolve }))
    await mount('/')
    await submit('数学')
    const initial = vi.mocked(api.post).mock.calls[0][0].options?.signal
    expect(initial?.aborted).toBe(false)
    button('资源').click()
    await flush()
    expect(initial?.aborted).toBe(true)
    const files = vi.mocked(api.get).mock.calls[0][0].options?.signal
    expect(files?.aborted).toBe(false)
    host.querySelector<HTMLButtonElement>('[aria-label="关闭搜索"]')!.click()
    expect(files?.aborted).toBe(true)
    finishFiles({ status: 500 } as never)
    finishCourse(searchResponse([course]) as never)
    await flush()
    expect(close).toHaveBeenCalledOnce()
    expect(host.querySelector('a, [role="alert"]')).toBeNull()
  })

  it('aborts an open request on an identity change or unmount', async () => {
    setRequestIdentity(0)
    vi.mocked(api.post).mockImplementation(() => new Promise(() => {}))
    await mount('/')
    await submit('数学')
    setRequestIdentity(7)
    expect(vi.mocked(api.post).mock.calls[0][0].options?.signal?.aborted).toBe(true)
    await reopen('/')
    await submit('数学')
    const second = vi.mocked(api.post).mock.calls[1][0].options?.signal
    expect(second?.aborted).toBe(false)
    await reopen('/')
    expect(second?.aborted).toBe(true)
    setRequestIdentity(0)
  })

  it('refocuses an already open review after a second search', async () => {
    const target = document.createElement('div')
    target.id = 'review-71'
    const focus = vi.fn()
    target.addEventListener('refocus-review', focus)
    document.body.append(target)
    try {
      vi.mocked(api.post).mockResolvedValueOnce(searchResponse([{
        id: 71, course: { id: 42, name: '数学分析' }, content: '讲解清楚', rating: 5,
        created_by: { nickname: '同学' }, like: { like: 2, dislike: 0 }, modify_time: '2025-01-01T00:00:00Z',
      }]) as never)
      await mount('/review/course/42#review-71')
      button('课程评价').click()
      await submit('讲解')
      host.querySelector('a')!.click()
      await flush()
      expect(focus).toHaveBeenCalledOnce()
    } finally {
      target.remove()
    }
  })

  it.each([
    { category: '课程', result: course, link: '/review/course/42' },
    { category: '教师', result: { id: 9, name: '李老师', school: '数学学院' }, link: '/review/teacher/9' },
    { category: '课程评价', result: {
      id: 71, course: { id: 42, name: '数学分析' }, content: '<p>讲解清楚</p>', rating: 5,
      created_by: { id: 1, nickname: '同学', avatar_uuid: '' }, modify_time: '2025-01-01T00:00:00Z',
      like: { like: 2, dislike: 0 }, semester: '2025 春',
    }, link: '/review/course/42#review-71' },
  ])('opens $category results in the current tab and retains the review anchor', async ({ category, result, link }) => {
    vi.mocked(api.post).mockResolvedValue(searchResponse([result]) as never)
    await mount('/')
    button(category).click()
    await submit('数学')
    const target = host.querySelector<HTMLAnchorElement>(`a[href="${link}"]`)!
    expect(target).not.toBeNull()
    expect(target.hasAttribute('target')).toBe(false)
    target.click()
    await flush()
    expect(router.currentRoute.value.fullPath).toBe(link)
    expect(close).toHaveBeenCalledOnce()
  })

  it('debounces trimmed keywords, cancels pending work for blank input, and ignores late search results', async () => {
    let finishOld!: (value: never) => void
    vi.mocked(api.post).mockImplementationOnce(() => new Promise(resolve => { finishOld = resolve }))
    await mount('/')
    await input('  数学  ')
    await vi.advanceTimersByTimeAsync(279)
    expect(api.post).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    await flush()
    expect(api.post).toHaveBeenCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/search/', query: { keyword: '数学', type: 'course', current_page: 1, page_size: 10 } })
    await input('线性代数')
    expect(vi.mocked(api.post).mock.calls[0][0].options?.signal?.aborted).toBe(true)
    await input('   ')
    await vi.advanceTimersByTimeAsync(700)
    finishOld(searchResponse([course]) as never)
    await flush()
    expect(api.post).toHaveBeenCalledOnce()
    expect(host.textContent).toContain('输入关键词开始搜索')
    expect(host.querySelector('a')).toBeNull()
    const field = host.querySelector<HTMLInputElement>('input')!
    field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    await flush()
    expect(api.post).toHaveBeenCalledOnce()
  })

  it.each([
    { category: '课程', path: '/' },
    { category: '资源', path: '/disk/课程' },
  ])('waits for backspace edits to stop before searching $category', async ({ category, path }) => {
    vi.mocked(api.get).mockResolvedValue({ status: 200, content: { entries: [], page: 1, page_size: 100, total_count: 0 } } as never)
    await mount(path)
    await input('  数学分析  ')
    await vi.advanceTimersByTimeAsync(200)
    expect(api.post).not.toHaveBeenCalled()
    expect(api.get).not.toHaveBeenCalled()

    await input('  数学分  ')
    await vi.advanceTimersByTimeAsync(200)
    expect(api.post).not.toHaveBeenCalled()
    expect(api.get).not.toHaveBeenCalled()

    await input('  数学  ')
    await vi.advanceTimersByTimeAsync(279)
    expect(api.post).not.toHaveBeenCalled()
    expect(api.get).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1)
    await flush()

    if (category === '课程') {
      expect(api.post).toHaveBeenCalledOnce()
      expect(api.post).toHaveBeenCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/search/', query: { keyword: '数学', type: 'course', current_page: 1, page_size: 10 } })
      expect(api.get).not.toHaveBeenCalled()
    } else {
      expect(api.get).toHaveBeenCalledOnce()
      expect(api.get).toHaveBeenCalledWith({ options: { signal: expect.any(AbortSignal) }, url: '/api/resources/search/', query: { q: '数学', path: '/课程', page: 1, type: 'file' } })
      expect(api.post).not.toHaveBeenCalled()
    }
  })

  it('submits Enter immediately while keeping composition Enter from submitting', async () => {
    await mount('/')
    await input('数学')
    const field = host.querySelector<HTMLInputElement>('input')!
    field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', isComposing: true, bubbles: true, cancelable: true }))
    await flush()
    expect(api.post).not.toHaveBeenCalled()
    field.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
    await flush()
    expect(api.post).toHaveBeenCalledOnce()
    await vi.advanceTimersByTimeAsync(700)
    expect(api.post).toHaveBeenCalledOnce()
  })

  it('offers an initial retry after a failure and renders the recovered search', async () => {
    vi.mocked(api.post).mockRejectedValueOnce(new Error('搜索连接失败'))
      .mockResolvedValueOnce(searchResponse([course]) as never)
    await mount('/')
    await submit('数学')
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('搜索连接失败')
    expect(host.textContent).not.toContain('添加新课程')
    button('重新搜索').click()
    await flush()
    expect(api.post).toHaveBeenCalledTimes(2)
    expect(host.querySelector('[role="alert"]')).toBeNull()
    expect(host.querySelector('a[href="/review/course/42"]')).not.toBeNull()
  })

  it('replaces a clamped page and removes duplicate ids when appending', async () => {
    const other = { ...course, id: 43 }
    vi.mocked(api.post).mockResolvedValueOnce(searchResponse([course], 3) as never)
      .mockResolvedValueOnce(searchResponse([course, other], 3, 2) as never)
      .mockResolvedValueOnce(searchResponse([other]) as never)
    await mount('/')
    await submit('数学')
    await scrollToEnd()
    expect(host.querySelectorAll('a')).toHaveLength(2)
    await scrollToEnd()
    expect(host.querySelectorAll('a')).toHaveLength(1)
    expect(host.querySelector('a')?.getAttribute('href')).toBe('/review/course/43')
    expect(host.textContent).toContain('共 1 条结果')
  })

  it('preserves results on a failed next page, retries that page, and blocks duplicate scroll requests', async () => {
    let finishPage!: (value: never) => void
    vi.mocked(api.post).mockResolvedValueOnce(searchResponse([course], 2) as never)
      .mockRejectedValueOnce(new Error('下一页连接失败'))
      .mockImplementationOnce(() => new Promise(resolve => { finishPage = resolve }))
    await mount('/')
    await submit('数学')
    await scrollToEnd()
    expect(vi.mocked(api.post).mock.calls[1][0].query).toEqual({ keyword: '数学', type: 'course', current_page: 2, page_size: 10 })
    expect(host.querySelector('a[href="/review/course/42"]')).not.toBeNull()
    expect(host.querySelector('[role="alert"]')?.textContent).toContain('下一页连接失败')
    button('重试').click()
    await flush()
    await scrollToEnd()
    expect(api.post).toHaveBeenCalledTimes(3)
    expect(vi.mocked(api.post).mock.calls[2][0].query).toEqual({ keyword: '数学', type: 'course', current_page: 2, page_size: 10 })
    finishPage(searchResponse([{ ...course, id: 43, name: '线性代数' }], 2, 2) as never)
    await flush()
    expect([...host.querySelectorAll('a')].map(target => target.getAttribute('href'))).toEqual(['/review/course/42', '/review/course/43'])
    expect(host.querySelector('[role="alert"]')).toBeNull()
  })
})
