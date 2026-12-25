import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, defineComponent, h, nextTick, ref, type App } from 'vue'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import Course from './Course.vue'
import type { CourseData } from '@/types/courseReview'

const mocks = vi.hoisted(() => ({ get: vi.fn(), put: vi.fn(), markPublished: vi.fn(() => true) }))
vi.mock('@/lib/requests', () => ({ api: { get: mocks.get, put: mocks.put } }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: vi.fn() }) }))
vi.mock('@/lib/useUser', () => ({ useUser: () => ({
  isLoggedIn: ref(true), userInfo: ref({ id: 2 }),
}) }))
vi.mock('@/components/courseReview/course/CourseMeta.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/courseReview/course/CourseTeachers.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/courseReview/course/CourseSkeleton.vue', () => ({ default: { render: () => h('div', 'course loading') } }))
vi.mock('@/components/courseReview/course/courseReviews/CourseReviewItem.vue', () => ({ default: defineComponent({
  props: ['review'], emits: ['reviewDeleted'],
  setup: (props, { emit }) => () => h('p', { 'data-review': props.review.id, onClick: () => emit('reviewDeleted') }, props.review.content),
}) }))
vi.mock('@/components/courseReview/course/courseReviews/ReviewEditorModal.vue', () => ({ default: defineComponent({
  props: ['initContent', 'conflict'], emits: ['submit', 'reload'],
  setup(props, { emit, expose }) {
    expose({ markPublished: mocks.markPublished })
    return () => h('div', [
      h('textarea'),
      h('button', { 'data-submit': '', onClick: () => emit('submit', { ...props.initContent, semester: 9 }) }),
      props.conflict && h('button', { 'data-reload': '', onClick: () => emit('reload') }),
    ])
  },
}) }))
vi.mock('@/components/layout/AppPageLayout.vue', () => ({ default: defineComponent({
  props: ['title'], setup: (props, { slots }) => () => h('main', [h('h1', props.title), slots.default?.()]),
}) }))
vi.mock('@/components/infoNErrors/404.vue', () => ({ default: { render: () => h('div', 'course missing') } }))
vi.mock('@/components/infoNErrors/500.vue', () => ({ default: { render: () => h('div', 'course failed') } }))

const response = (id = 42, page = 1, name = `Course ${id}`) => {
  const content: CourseData = {
    id, name, code: 'TEST', category: 'general', school: 'School', teachers: [], semester: [],
    like: { like: 0, dislike: 0, user_option: 0 }, rating_avg: '4', normalized_rating_avg: '4',
    request_user_review_id: null, request_user_review: null, total_review_count: 20, other_dup_name_course: [],
    reviews: { page, max_page: 2, count: 20, results: [{
      id: 9, is_deleted: false, content: 'existing review', rating: 4, modified_time: '', created_time: '', edited: false,
      like: { like: 0, dislike: 0, user_option: 0 }, difficulty: 3, grade: 3, homework: 3, reward: 3, semester: '2026 秋',
      author: { id: 2, nickname: 'Author', avatar: '', anonymous: false, is_student: false }, reply_count: 0, reply_next_cursor: null, reply: [],
    }], facets: {
      selected_semester_name: null,
      semesters: [{ semester_id: 7, semester__name: '2026 秋', count: 10 }], ratings: [{ rating: 5, count: 10 }],
    } },
  }
  return { status: 200, content }
}
const deferred = () => {
  let resolve!: (result: ReturnType<typeof response>) => void
  const promise = new Promise<ReturnType<typeof response>>(res => { resolve = res })
  return { resolve, promise }
}
const editable = (id = 9, version = 'v1') => {
  const row = response()
  row.content.request_user_review_id = id
  row.content.request_user_review = {
    id, version, content: 'original', semester: 7, anonymous: false,
    rating: 4, grade: 3, homework: 3, reward: 3, difficulty: 3,
  }
  return row
}
const openEditor = async () => {
  const edit = [...container.querySelectorAll('button')].find(button => button.textContent?.trim() === '编辑评价')!
  edit.click()
  await flush()
}
const flush = async () => {
  await new Promise(resolve => setTimeout(resolve, 0))
  for (let i = 0; i < 8; i++) { await Promise.resolve(); await nextTick() }
}
let app: App | undefined
let container: HTMLDivElement
const originalScroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView')
const mount = async (path = '/review/course/42') => {
  const router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/review/course', component: { render: () => h('p', 'course directory') } },
    { path: '/review/course/:id', name: 'courseReviewItem', component: Course },
    { path: '/review/teacher/:id', component: { render: () => h('p', 'teacher detail') } },
  ] })
  await router.push(path)
  app = createApp(RouterView).use(router)
  app.mount(container)
  await flush()
  return router
}
const sortTrigger = () => container.querySelector<HTMLButtonElement>('button[aria-label^="排序: "]')!
const filterTrigger = (label: '学期' | '评分') => container.querySelector<HTMLElement>(`[role="combobox"][aria-label="${label}"]`)!
const key = async (element: HTMLElement, value: string) => {
  element.dispatchEvent(new KeyboardEvent('keydown', { key: value, code: value, bubbles: true, cancelable: true }))
  await flush()
}
const sortMenu = () => document.body.querySelector<HTMLElement>('[role="menu"]')!
const waitOptions = { timeout: 2_000, interval: 10 }
const waitForSortMenu = async () => {
  await vi.waitFor(() => expect(sortMenu()?.querySelector('[role="menuitemradio"]')).toBeTruthy(), waitOptions)
  return sortMenu()
}
const waitForFocus = async (element: HTMLElement) => {
  await vi.waitFor(() => expect(document.activeElement).toBe(element), waitOptions)
}
const waitForSortClosed = async (trigger: HTMLElement) => {
  // Reka returns focus in a timer after its portal unmounts. Wait for both
  // observable states instead of assuming that a fixed delay has completed it.
  await vi.waitFor(() => {
    expect(sortMenu()).toBeNull()
    expect(document.activeElement).toBe(trigger)
  }, waitOptions)
}
const selectSort = async (label: string) => {
  const trigger = sortTrigger()
  trigger.focus()
  await key(trigger, 'ArrowDown')
  const menu = await waitForSortMenu()
  const option = [...menu.querySelectorAll<HTMLElement>('[role="menuitemradio"]')]
    .find(item => item.textContent?.trim() === label)!
  option.focus()
  await waitForFocus(option)
  await key(option, 'Enter')
  await waitForSortClosed(trigger)
}
const selectFilter = async (label: '学期' | '评分', optionLabel: string) => {
  const trigger = filterTrigger(label)
  trigger.focus()
  await key(trigger, 'ArrowDown')
  let option: HTMLElement | undefined
  await vi.waitFor(() => {
    option = [...document.body.querySelectorAll<HTMLElement>('[data-shadcn-select-menu] [role="option"]')]
      .find(item => item.textContent?.trim() === optionLabel)
    expect(option).toBeDefined()
  }, waitOptions)
  if (!option) throw new Error(`Missing filter option: ${optionLabel}`)
  option.focus()
  await waitForFocus(option)
  await key(option, 'Enter')
  await vi.waitFor(() => expect(document.body.querySelector('[data-shadcn-select-menu]')).toBeNull(), waitOptions)
  await waitForFocus(trigger)
}
const expectControls = (sort: string, semester: string, rating: string) => {
  expect(sortTrigger().getAttribute('aria-label')).toBe(`排序: ${sort}`)
  expect(filterTrigger('学期').textContent).toContain(semester)
  expect(filterTrigger('评分').textContent).toContain(rating)
}

beforeEach(() => {
  vi.clearAllMocks()
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  Element.prototype.scrollIntoView = vi.fn()
  mocks.get.mockReset().mockResolvedValue(response())
  container = document.createElement('div')
  document.body.append(container)
})
afterEach(() => {
  app?.unmount()
  app = undefined
  container.remove()
  if (originalScroll) Object.defineProperty(Element.prototype, 'scrollIntoView', originalScroll)
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView')
  vi.unstubAllGlobals()
})

describe('course review query state', () => {
  it('focuses other offerings from the header and links to separate teacher teams', async () => {
    const info = response()
    info.content.other_dup_name_course = [
      { course_id: 99, teacher_name: '其他学院教师', school: 'Other school', rating: 4.5, normalized_rating: 3.7 },
      { course_id: 12, teacher_name: '张老师,李老师', school: 'School', rating: 3.25, normalized_rating: 2.8 },
      { course_id: 53, teacher_name: '王老师', school: 'School', rating: 0, normalized_rating: 3 },
    ]
    mocks.get.mockResolvedValueOnce(info)
    const router = await mount()
    container.querySelector<HTMLButtonElement>('[aria-controls="same-name-courses"]')!.click()
    const section = container.querySelector('#same-name-courses')!
    expect(document.activeElement).toBe(section)
    expect(section.textContent).toContain('Other school')
    const link = section.querySelector('a')!
    expect(link.textContent).toContain('张老师,李老师')
    expect(link.querySelector('svg')?.parentElement?.textContent).toContain('均分 3.3')
    expect(link.textContent).toContain('归一化平均分 2.8')
    expect(section.querySelector('a[href="/review/course/53"]')?.textContent).toContain('暂无评分')
    link.click()
    await flush()
    expect(router.currentRoute.value.path).toBe('/review/course/12')
  })

  it('keeps the active filters and refreshes both labels after deletion', async () => {
    const router = await mount('/review/course/42?semester=7&rating=5&page=1')
    expectControls('最多点赞', '2026 秋 (10)', '5 星 (10)')
    const next = response()
    next.content.reviews.facets.semesters[0].count = 9
    next.content.reviews.facets.ratings[0].count = 9
    mocks.get.mockResolvedValueOnce(next)
    container.querySelector<HTMLElement>('[data-review]')!.click()
    await flush()
    expect(router.currentRoute.value.query).toMatchObject({ semester: '7', rating: '5' })
    expectControls('最多点赞', '2026 秋 (9)', '5 星 (9)')
  })

  it.each([
    ['2025 春', '2025 春（已无评价）'],
    [null, '所选学期（已无评价）'],
  ])('displays an expired term (%s) without an internal ID and lets readers clear it', async (name, label) => {
    const next = response()
    next.content.reviews.facets.selected_semester_name = name
    next.content.reviews.facets.ratings = []
    next.content.reviews.results = []
    mocks.get.mockResolvedValueOnce(next)
    const router = await mount('/review/course/42?semester=99')
    expect(filterTrigger('学期').textContent).toContain(label)
    expect(filterTrigger('学期').textContent).not.toContain('99')
    ;[...container.querySelectorAll('button')].find(b => b.textContent?.trim() === '清除筛选')!.click()
    await flush()
    expect(router.currentRoute.value.query.semester).toBeUndefined()
  })

  it('updates cross-filter counts, disables unavailable stars and keeps compatible choices', async () => {
    const all = response()
    all.content.reviews.facets.ratings.push({ rating: 3, count: 3 })
    const term = response()
    term.content.reviews.facets.ratings = [{ rating: 5, count: 2 }, { rating: 4, count: 8 }]
    const both = response()
    both.content.reviews.facets = {
      selected_semester_name: '2026 秋',
      semesters: [
        { semester_id: 7, semester__name: '2026 秋', count: 2 },
        { semester_id: 8, semester__name: '2026 春', count: 8 },
      ],
      ratings: term.content.reviews.facets.ratings,
    }
    mocks.get.mockResolvedValueOnce(all).mockResolvedValueOnce(term).mockResolvedValueOnce(both)
    const router = await mount()
    await selectFilter('学期', '2026 秋 (10)')
    const trigger = filterTrigger('评分')
    trigger.focus()
    await key(trigger, 'ArrowDown')
    await vi.waitFor(() => {
      const options = [...document.body.querySelectorAll('[data-shadcn-select-menu] [role="option"]')]
      expect(options.find(option => option.textContent?.trim() === '3 星 (0)')?.getAttribute('aria-disabled')).toBe('true')
    }, waitOptions)
    await key(document.activeElement as HTMLElement, 'Escape')
    await waitForFocus(trigger)
    await selectFilter('评分', '5 星 (2)')
    expectControls('最多点赞', '2026 秋 (2)', '5 星 (2)')
    expect(router.currentRoute.value.query).toMatchObject({ semester: '7', rating: '5' })
  })

  it('blocks only the filter with stale counts while the other choice is loading', async () => {
    const term = deferred()
    const both = deferred()
    const all = response()
    all.content.reviews.facets.ratings.push({ rating: 3, count: 3 })
    mocks.get.mockResolvedValueOnce(all).mockReturnValueOnce(term.promise).mockReturnValueOnce(both.promise)
    await mount()
    await selectFilter('学期', '2026 秋 (10)')
    expect(filterTrigger('评分').matches(':disabled')).toBe(true)
    expect(filterTrigger('评分').textContent).toContain('正在更新评分')
    expect(filterTrigger('学期').matches(':disabled')).toBe(false)
    term.resolve(response())
    await flush()
    expect(filterTrigger('评分').matches(':disabled')).toBe(false)
    await selectFilter('评分', '5 星 (10)')
    expect(filterTrigger('学期').matches(':disabled')).toBe(true)
    expect(filterTrigger('学期').textContent).not.toContain('(10)')
    expect(filterTrigger('评分').matches(':disabled')).toBe(false)
    const next = response()
    next.content.reviews.facets.semesters[0].count = 4
    next.content.reviews.facets.ratings[0].count = 4
    both.resolve(next)
    await flush()
    expect(filterTrigger('学期').matches(':disabled')).toBe(false)
    expectControls('最多点赞', '2026 秋 (4)', '5 星 (4)')
  })

  it('recovers an empty combination from an old link by clearing only the rating', async () => {
    const empty = response()
    empty.content.reviews.results = []
    empty.content.reviews.facets = {
      selected_semester_name: '2026 秋',
      semesters: [{ semester_id: 8, semester__name: '2026 春', count: 3 }],
      ratings: [{ rating: 5, count: 10 }],
    }
    mocks.get.mockResolvedValueOnce(empty)
    const router = await mount('/review/course/42?semester=7&rating=3')
    expectControls('最多点赞', '2026 秋（无匹配）', '3 星 (0)')
    await selectFilter('评分', '全部评分')
    expect(router.currentRoute.value.query).toEqual({ semester: '7', page: '1' })
    expectControls('最多点赞', '2026 秋 (10)', '全部评分')
    expect(container.querySelector('[data-review="9"]')).toBeTruthy()
  })

  it('anchors paging and filtering above both the title and the review action', async () => {
    mocks.get.mockResolvedValue(editable())
    await mount()
    const header = container.querySelector('[aria-busy] > header')!
    expect(header.textContent).toContain('同学评价')
    expect(header.textContent).toContain('编辑评价')
    expect(header.classList.contains('scroll-mt-24')).toBe(true)
    const scroll = vi.mocked(Element.prototype.scrollIntoView)
    container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click()
    await flush()
    expect(scroll.mock.contexts.at(-1)).toBe(header)
    scroll.mockClear()
    await selectFilter('学期', '2026 秋 (10)')
    expect(scroll.mock.contexts).toContain(header)
  })

  it('offers to locate a filtered reply without losing the hash and explains an expired link', async () => {
    const target = response()
    target.content.reviews.results[0].focus_reply_id = 22
    mocks.get.mockResolvedValueOnce(response()).mockResolvedValueOnce(target)
    const router = await mount('/review/course/42?semester=7&rating=5&sort=newest#reply-22')
    expect(container.textContent).toContain('当前筛选结果中没有这条回复')
    ;[...container.querySelectorAll('button')].find(b => b.textContent?.trim() === '清除筛选并重新定位')!.click()
    await flush()
    expect(router.currentRoute.value.query).toEqual({ sort: 'newest', page: '1' })
    expect(router.currentRoute.value.hash).toBe('#reply-22')
    expect(mocks.get.mock.lastCall?.[0].query.focus_reply_id).toBe(22)
    expect(container.textContent).not.toContain('没有这条回复')
    expect(container.textContent).not.toContain('链接可能已失效')
    await router.push({ hash: '#reply-999' })
    await flush()
    expect(container.textContent).toContain('链接可能已失效')
  })

  it('keeps the original identity and draft on conflict even when the course refreshes in the editor', async () => {
    mocks.get.mockResolvedValueOnce(editable()).mockResolvedValue(editable(10, 'v2'))
    const router = await mount()
    await openEditor()
    const editor = container.querySelector('textarea')!
    editor.value = 'unsaved changes'
    await router.replace({ query: { sort: 'highest' } })
    await flush()
    mocks.put.mockResolvedValueOnce({ status: 409 })
    container.querySelector<HTMLButtonElement>('[data-submit]')!.click()
    await flush()
    expect(mocks.put).toHaveBeenCalledWith(expect.objectContaining({
      query: expect.objectContaining({ review_id: 9, version: 'v1' }),
    }))
    expect(container.querySelector('textarea')?.value).toBe('unsaved changes')
    expect(mocks.markPublished).not.toHaveBeenCalled()
    container.querySelector<HTMLButtonElement>('[data-reload]')!.click()
    await flush()
    expect(container.querySelector('textarea')).toBeNull()
    expect(mocks.get).toHaveBeenCalledTimes(3)
  })

  it('removes incompatible filters, resets the page and focuses the saved review in a single reload', async () => {
    mocks.get.mockResolvedValue(editable())
    mocks.put.mockResolvedValueOnce({ status: 200, content: { review_id: 9, version: 'v2' } })
    const router = await mount('/review/course/42?source=directory&sort=newest&page=2&semester=7&rating=5')
    await openEditor()
    container.querySelector<HTMLButtonElement>('[data-submit]')!.click()
    await flush()
    expect(router.currentRoute.value.query).toEqual({ source: 'directory', sort: 'newest', page: '1' })
    expect(router.currentRoute.value.hash).toBe('#review-9')
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(mocks.get.mock.lastCall?.[0].query.focus_review_id).toBe(9)
    expect(mocks.markPublished).toHaveBeenCalledOnce()
  })

  it('omits unnamed legacy terms from the review filters', async () => {
    const legacy = response()
    legacy.content.reviews.facets.semesters.push({ semester_id: 8, semester__name: '  ', count: 3 })
    mocks.get.mockResolvedValueOnce(legacy)
    await mount()
    const trigger = filterTrigger('学期')
    trigger.focus()
    await key(trigger, 'ArrowDown')
    await vi.waitFor(() => {
      const options = document.body.querySelectorAll('[data-shadcn-select-menu] [role="option"]')
      expect([...options].map(item => item.textContent?.trim())).toEqual(['全部学期', '2026 秋 (10)'])
    }, waitOptions)
  })

  it('selects sorting by keyboard, preserves both filters and restores focus after Escape', async () => {
    mocks.get.mockResolvedValue(response(42, 2))
    const router = await mount('/review/course/42?source=directory&page=2&semester=7&rating=5')
    const trigger = sortTrigger()
    trigger.focus()
    await key(trigger, 'Enter')
    const menu = await waitForSortMenu()
    const options = [...menu.querySelectorAll<HTMLElement>('[role="menuitemradio"]')]
    expect(options.map(option => option.textContent?.trim())).toEqual([
      '最多点赞', '最新点评', '最旧点评', '评分: 高-低', '评分: 低-高',
    ])
    expect(options[0].getAttribute('aria-checked')).toBe('true')
    await waitForFocus(options[0])
    await key(options[0], 'ArrowDown')
    await waitForFocus(options[1])
    await key(options[1], 'Enter')
    await waitForSortClosed(trigger)
    expect(router.currentRoute.value.query).toEqual({ source: 'directory', page: '1', semester: '7', rating: '5', sort: 'newest' })
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      page: 1, pageSize: 10, sort: 'newest', semester: 7, rating: 5,
    }) }))
    expectControls('最新点评', '2026 秋 (10)', '5 星 (10)')
    mocks.get.mockClear()
    await key(trigger, 'ArrowDown')
    const reopenedMenu = await waitForSortMenu()
    expect(reopenedMenu.querySelector('[aria-checked="true"]')?.textContent?.trim()).toBe('最新点评')
    await waitForFocus(reopenedMenu.querySelector<HTMLElement>('[role="menuitemradio"]')!)
    await key(document.activeElement as HTMLElement, 'End')
    const lastOption = [...reopenedMenu.querySelectorAll<HTMLElement>('[role="menuitemradio"]')].at(-1)!
    await waitForFocus(lastOption)
    expect(lastOption.textContent?.trim()).toBe('评分: 低-高')
    await key(document.activeElement as HTMLElement, 'Escape')
    await waitForSortClosed(trigger)
    expectControls('最新点评', '2026 秋 (10)', '5 星 (10)')
    expect(router.currentRoute.value.query.sort).toBe('newest')
    expect(mocks.get).not.toHaveBeenCalled()
  })

  it('clears either Shadcn filter independently while preserving sorting and unrelated URL state', async () => {
    const router = await mount('/review/course/42?source=directory&page=2&sort=highest&semester=7&rating=5')
    await selectFilter('学期', '全部学期')
    expect(router.currentRoute.value.query).toEqual({ source: 'directory', page: '1', sort: 'highest', rating: '5' })
    expectControls('评分: 高-低', '全部学期', '5 星 (10)')
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      page: 1, sort: 'highest', rating: 5,
    }) }))
    expect(mocks.get.mock.lastCall?.[0].query).not.toHaveProperty('semester')

    await router.push({ query: { ...router.currentRoute.value.query, semester: '7', page: '2' } })
    await flush()
    await selectFilter('评分', '全部评分')
    expect(router.currentRoute.value.query).toEqual({ source: 'directory', page: '1', sort: 'highest', semester: '7' })
    expectControls('评分: 高-低', '2026 秋 (10)', '全部评分')
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      page: 1, sort: 'highest', semester: 7,
    }) }))
    expect(mocks.get.mock.lastCall?.[0].query).not.toHaveProperty('rating')
  })

  it('preserves controls and the editor during refresh and keeps every filter on the next page', async () => {
    await mount('/review/course/42?rating=5')
    const toolbar = sortTrigger()
    const previousReview = container.querySelector('[data-review="9"]')
    const writeReview = [...container.querySelectorAll<HTMLButtonElement>('button')]
      .find(button => button.textContent?.trim() === '写下评价')!
    writeReview.click()
    await flush()
    const editor = container.querySelector('textarea')!
    editor.value = 'unfinished review'
    const pending = [deferred(), deferred(), deferred()]
    mocks.get.mockReturnValueOnce(pending[0].promise).mockReturnValueOnce(pending[1].promise).mockReturnValueOnce(pending[2].promise)
    await selectSort('最旧点评')
    await selectFilter('学期', '2026 秋 (10)')
    await selectSort('最新点评')
    expect(sortTrigger()).toBe(toolbar)
    expect(container.querySelector('[data-review="9"]')).toBe(previousReview)
    expect(container.querySelector('textarea')).toBe(editor)
    expect(editor.value).toBe('unfinished review')
    expect(container.querySelector('section')?.getAttribute('aria-busy')).toBe('true')
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      page: 1, pageSize: 10, sort: 'newest', semester: 7, rating: 5,
    }) }))
    pending[2].resolve(response(42, 1, 'Newest result'))
    await flush()
    expect(container.querySelector('[data-review="9"]')).not.toBe(previousReview)
    expect(container.querySelector('textarea')).toBe(editor)
    pending[0].resolve({ ...response(42, 1, 'Obsolete result'), status: 404 })
    pending[1].resolve(response(42, 1, 'Obsolete result'))
    await flush()
    expect(container.textContent).toContain('Newest result')
    expect(document.title).toContain('Newest result')
    expect(container.textContent).not.toContain('course missing')
    expectControls('最新点评', '2026 秋 (10)', '5 星 (10)')
    mocks.get.mockResolvedValueOnce(response(42, 2))
    container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click()
    await flush()
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      page: 2, pageSize: 10, sort: 'newest', semester: 7, rating: 5,
    }) }))
  })

  it('does not stop the latest loading state when an earlier filter request completes', async () => {
    await mount()
    const first = deferred()
    const last = deferred()
    mocks.get.mockReturnValueOnce(first.promise).mockReturnValueOnce(last.promise)
    await selectSort('最新点评')
    await selectFilter('评分', '5 星 (10)')
    first.resolve(response())
    await flush()
    expect(container.querySelector('section')?.getAttribute('aria-busy')).toBe('true')
    last.resolve(response())
    await flush()
    expect(container.querySelector('section')?.getAttribute('aria-busy')).toBe('false')
  })

  it('keeps filters for hash navigation and resets them when moving to another course', async () => {
    const router = await mount()
    await selectSort('评分: 高-低')
    await selectFilter('学期', '2026 秋 (10)')
    await router.push({ path: '/review/course/42', query: router.currentRoute.value.query, hash: '#review-9' })
    await flush()
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      sort: 'highest', semester: 7, focus_review_id: 9,
    }) }))
    const oldCourse = deferred()
    const newCourse = deferred()
    mocks.get.mockReturnValueOnce(oldCourse.promise).mockReturnValueOnce(newCourse.promise)
    await selectFilter('评分', '5 星 (10)')
    await router.push('/review/course/43')
    await flush()
    expect(container.textContent).toContain('course loading')
    expect(sortTrigger()).toBeNull()
    expect(container.querySelector('[role="combobox"]')).toBeNull()
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({
      params: { id: 43 }, query: { page: 1, pageSize: 10, sort: 'liked', focus_review_id: undefined, focus_reply_id: undefined },
    }))
    newCourse.resolve(response(43))
    oldCourse.resolve(response(42, 1, 'old course'))
    await flush()
    expect(container.textContent).toContain('Course 43')
    expectControls('最多点赞', '全部学期', '全部评分')
  })

  it('restores review filters and pagination after returning from a teacher page', async () => {
    const router = await mount()
    await selectSort('评分: 高-低')
    await selectFilter('学期', '2026 秋 (10)')
    await selectFilter('评分', '5 星 (10)')
    mocks.get.mockResolvedValue(response(42, 2))
    container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click()
    await flush()
    expect(router.currentRoute.value.query).toEqual({ sort: 'highest', semester: '7', rating: '5', page: '2' })
    await router.push('/review/teacher/9')
    await new Promise<void>(resolve => { const stop = router.afterEach(() => { stop(); resolve() }); router.back() })
    await flush()
    expectControls('评分: 高-低', '2026 秋 (10)', '5 星 (10)')
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({
      page: 2, sort: 'highest', semester: 7, rating: 5,
    }) }))
    await new Promise<void>(resolve => { const stop = router.afterEach(() => { stop(); resolve() }); router.back() })
    await flush()
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({ query: expect.objectContaining({ page: 1 }) }))
  })
})
