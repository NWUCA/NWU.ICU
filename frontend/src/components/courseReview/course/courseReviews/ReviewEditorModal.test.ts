import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, defineComponent, h, nextTick, ref, type App } from 'vue'
import ReviewEditorModal from './ReviewEditorModal.vue'
import type { CourseData, ReviewDataBase } from '@/types/courseReview'
import { loadCourseReviewDraft, saveCourseReviewDraft } from '@/lib/courseReviewDraft'

const mocks = vi.hoisted(() => ({ get: vi.fn(), confirm: vi.fn(), close: vi.fn(), reload: vi.fn() }))
vi.mock('@/lib/requests', () => ({ api: { get: mocks.get } }))
vi.mock('@/lib/useShadcnDialog', () => ({ useShadcnDialog: () => ({ confirm: mocks.confirm }) }))
vi.mock('@/components/tiptap/editor/Editor.vue', () => ({ default: defineComponent({
  props: ['modelValue'], emits: ['update:modelValue'],
  setup: (props, { emit }) => () => h('textarea', {
    value: props.modelValue,
    onInput: (event: Event) => emit('update:modelValue', (event.target as HTMLTextAreaElement).value),
  }),
}) }))

vi.mock('@/components/common/ShadcnSelect.vue', () => ({ default: defineComponent({
  props: ['value', 'options'], emits: ['update:value'],
  setup: (props, { emit }) => () => h('select', {
    value: props.value ?? '',
    onChange: (event: Event) => emit('update:value', Number((event.target as HTMLSelectElement).value)),
  }, [h('option', { value: '' }, '选择学期'), ...props.options.map((option: { value: number; label: string }) =>
    h('option', { value: option.value }, option.label))]),
}) }))
const review = (semester: number): ReviewDataBase => ({
  course: 42, semester, content: '<p>existing review</p>', anonymous: false,
  rating: 4, difficulty: 3, grade: 3, homework: 3, reward: 3,
})
const flush = async () => {
  for (let i = 0; i < 5; i++) { await Promise.resolve(); await nextTick() }
}
let app: App | undefined
let container: HTMLDivElement
const submit = vi.fn()
const submitting = ref(false)
const button = (text: string) => [...container.querySelectorAll<HTMLButtonElement>('button')]
  .find(item => item.textContent?.trim() === text)!
const mount = async (initContent: ReviewDataBase | null) => {
  app = createApp({ render: () => h(ReviewEditorModal, {
    courseData: { id: 42 } as CourseData, initContent, modelValue: true, submitting: submitting.value, userId: 1,
    reviewId: initContent ? 9 : null, onSubmit: submit,
    reviewVersion: initContent ? 'current' : undefined, onReload: mocks.reload,
    'onUpdate:modelValue': mocks.close,
  }) })
  app.mount(container)
  await flush()
}

beforeEach(() => {
  submitting.value = false
  vi.clearAllMocks()
  localStorage.clear()
  mocks.get.mockResolvedValue({ status: 200, content: { 7: '2026-2027 秋', 9: '2026-2027 春' } })
  mocks.confirm.mockResolvedValue(true)
  container = document.createElement('div')
  document.body.append(container)
})
afterEach(() => {
  app?.unmount()
  vi.unstubAllGlobals()
  container.remove()
})

describe('review semester initialization', () => {
  it('locks all submission fields and navigation while the response is pending', async () => {
    await mount(review(7))
    button('继续').click()
    await flush()
    button('发布评价').click()
    submitting.value = true
    await flush()
    for (const text of ['返回修改', '上一步', '清空草稿']) expect(button(text).disabled).toBe(true)
    expect(container.querySelector<HTMLInputElement>('#anonymous')?.disabled).toBe(true)
    expect(container.querySelector<HTMLButtonElement>('[role=radio][type=button]')?.disabled).toBe(true)
    expect(container.querySelector('select')?.hasAttribute('disabled')).toBe(true)
    button('返回修改').click()
    await flush()
    expect(container.querySelector('textarea')).toBeNull()
  })

  it('persists an image alone on close but keeps the text requirement for publishing', async () => {
    await mount(null)
    const editor = container.querySelector('textarea')!
    editor.value = '<img src="/api/download/picture/"><p></p>'
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    expect(button('继续').disabled).toBe(true)
    button('取消').click()
    await flush()
    expect(mocks.confirm).toHaveBeenCalledOnce()
    app!.unmount()
    await mount(null)
    expect(container.querySelector('textarea')?.value).toContain('/api/download/picture/')
  })

  it('offers only the same account and course’s orphaned drafts without touching the replacement', async () => {
    vi.stubGlobal('ResizeObserver', class { observe() {} disconnect() {} })
    const draft = { ...review(7), content: '<p>暗室开放时间</p><img src="/api/download/picture/">', updatedAt: '', baseVersion: 'old' }
    saveCourseReviewDraft(1, 42, 8, draft)
    saveCourseReviewDraft(2, 42, 8, draft)
    saveCourseReviewDraft(1, 41, 8, draft)
    await mount({ ...review(7), anonymous: true })
    expect(container.querySelectorAll('details')).toHaveLength(1)
    const details = container.querySelector('details')!
    details.open = true
    details.dispatchEvent(new Event('toggle'))
    await flush()
    expect(details.querySelector('.ProseMirror')?.textContent).toContain('暗室开放时间')
    expect(details.querySelector('.ProseMirror')?.getAttribute('contenteditable')).toBe('false')
    expect(details.querySelector('img')?.getAttribute('src')).toBe('/api/download/picture/')
    const write = vi.fn()
    vi.stubGlobal('ClipboardItem', class { constructor(readonly data: Record<string, Blob>) {} })
    vi.stubGlobal('navigator', { ...navigator, clipboard: { write } })
    button('复制正文').click()
    await flush()
    expect(write.mock.calls[0][0][0].data['text/html']).toBeInstanceOf(Blob)
    expect(container.querySelector<HTMLTextAreaElement>('textarea:not([readonly])')?.value).toBe(review(7).content)
    button('舍弃旧草稿').click()
    await flush()
    expect(loadCourseReviewDraft(1, 42, 8)).toBeNull()
    expect(loadCourseReviewDraft(2, 42, 8)).not.toBeNull()
    button('继续').click()
    await flush()
    expect(container.querySelector<HTMLInputElement>('#anonymous')?.checked).toBe(true)
  })

  it('keeps a cleared editing draft empty through close, beforeunload and disposal', async () => {
    saveCourseReviewDraft(1, 42, 9, { ...review(7), content: '待清空的草稿', updatedAt: '', baseVersion: 'current' })
    await mount(review(7))
    button('清空草稿').click()
    await flush()
    button('确认清空').click()
    await flush()
    expect(container.querySelector('textarea')?.value).toBe(review(7).content)
    button('取消').click()
    await flush()
    expect(mocks.confirm).not.toHaveBeenCalled()
    const unload = new Event('beforeunload', { cancelable: true })
    window.dispatchEvent(unload)
    expect(unload.defaultPrevented).toBe(false)
    app?.unmount()
    app = undefined
    expect(loadCourseReviewDraft(1, 42, 9)).toBeNull()
  })

  it('does not turn a missing semester into an edit when simply opening and closing a review', async () => {
    await mount(review(6))
    button('取消').click()
    await flush()
    expect(mocks.confirm).not.toHaveBeenCalled()
    expect(loadCourseReviewDraft(1, 42, 9)).toBeNull()
  })

  it('keeps a recovered stale draft available for copying without upgrading its original version', async () => {
    saveCourseReviewDraft(1, 42, 9, { ...review(7), content: '未发布的旧稿', updatedAt: '', baseVersion: 'old' })
    await mount(review(7))
    expect(container.querySelector('textarea')?.value).toBe('未发布的旧稿')
    button('继续').click()
    await flush()
    expect(button('发布评价').disabled).toBe(true)
    mocks.confirm.mockResolvedValueOnce(false)
    button('重新加载评价').click()
    await flush()
    expect(mocks.reload).not.toHaveBeenCalled()
    expect(loadCourseReviewDraft(1, 42, 9)?.baseVersion).toBe('old')
    button('重新加载评价').click()
    await flush()
    expect(mocks.reload).toHaveBeenCalledOnce()
    expect(loadCourseReviewDraft(1, 42, 9)).toBeNull()
  })

  it('publishes the selected overall star rating while preserving the other course metrics', async () => {
    await mount(null)
    const editor = container.querySelector('textarea')!
    editor.value = '值得推荐的课程'
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    button('继续').click()
    await flush()
    const group = container.querySelector<HTMLElement>('[role="radiogroup"][aria-label="总体评分"]')!
    expect(group.querySelector<HTMLInputElement>('input:checked')?.value).toBe('3')
    group.querySelector<HTMLInputElement>('[aria-label="5 星"]')!.click()
    await flush()
    expect(group.querySelector<HTMLInputElement>('input:checked')?.value).toBe('5')
    expect(container.textContent).toContain('强烈推荐')
    button('发布评价').click()
    expect(submit).toHaveBeenCalledWith(expect.objectContaining({
      rating: 5, semester: 9, difficulty: 3, homework: 3, grade: 3, reward: 3,
    }))
  })

  it('restores existing review stars and saves a changed score with the editing draft', async () => {
    await mount(review(7))
    button('继续').click()
    await flush()
    const group = container.querySelector<HTMLElement>('[role="radiogroup"][aria-label="总体评分"]')!
    expect(group.querySelector<HTMLInputElement>('input:checked')?.value).toBe('4')
    group.querySelector<HTMLInputElement>('[aria-label="2 星"]')!.click()
    await flush()
    expect(container.textContent).toContain('不太推荐')
    button('上一步').click()
    await flush()
    button('取消').click()
    await flush()
    expect(loadCourseReviewDraft(1, 42, 9)?.rating).toBe(2)
    expect(mocks.close).toHaveBeenCalledWith(false)
  })

  it('keeps the edited draft when Shadcn close confirmation is canceled and closes only after acceptance', async () => {
    await mount(null)
    const editor = container.querySelector('textarea')!
    editor.value = '尚未发布的评价'
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()

    mocks.confirm.mockResolvedValueOnce(false)
    button('取消').click()
    await flush()
    expect(mocks.confirm).toHaveBeenCalledWith(expect.objectContaining({ title: '关闭评价编辑器', cancelText: '继续编辑' }))
    expect(mocks.close).not.toHaveBeenCalled()
    expect(loadCourseReviewDraft(1, 42, null)?.content).toBe('尚未发布的评价')
    expect(editor.value).toBe('尚未发布的评价')

    button('取消').click()
    await flush()
    expect(mocks.close).toHaveBeenCalledWith(false)
    expect(loadCourseReviewDraft(1, 42, null)?.content).toBe('尚未发布的评价')
  })

  it('restores and submits the semester ID independently of its year-based label', async () => {
    await mount(review(7))
    button('继续').click()
    await flush()
    expect(container.querySelector('select')?.value).toBe('7')
    expect(button('发布评价').disabled).toBe(false)
    button('发布评价').click()
    expect(submit).toHaveBeenCalledWith(expect.objectContaining({ semester: 7 }))
  })

  it('requires selection when the previous semester is no longer available', async () => {
    await mount(review(6))
    button('继续').click()
    await flush()
    expect(container.querySelector('select')?.value).toBe('')
    expect(button('发布评价').disabled).toBe(true)
  })

  it('requires a new selection for a legacy review whose semester has no name', async () => {
    mocks.get.mockResolvedValueOnce({ status: 200, content: { 2: '2026-春', 7: null, 9: '', 10: '  ' } })
    await mount(review(7))
    button('继续').click()
    await flush()
    const select = container.querySelector('select')!
    expect([...select.options].map(option => option.value)).toEqual(['', '2'])
    expect(select.value).toBe('')
    expect(button('发布评价').disabled).toBe(true)
  })

  it('continues to default a new review to the newest available semester', async () => {
    await mount(null)
    const editor = container.querySelector('textarea')!
    editor.value = 'new review'
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    button('继续').click()
    await flush()
    expect(container.querySelector('select')?.value).toBe('9')
    button('发布评价').click()
    expect(submit).toHaveBeenCalledWith(expect.objectContaining({ semester: 9 }))
  })

  it('orders backfilled terms by year and season while submitting the original ID', async () => {
    mocks.get.mockResolvedValueOnce({
      status: 200, content: { 2: '2026-秋', 3: '2026-春', 9: '2025-秋', 10: '暑期课程' },
    })
    await mount(null)
    const editor = container.querySelector('textarea')!
    editor.value = 'new review'
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    button('继续').click()
    await flush()
    const select = container.querySelector('select')!
    expect([...select.options].slice(1).map(option => option.text)).toEqual([
      '2026-秋', '2026-春', '2025-秋', '暑期课程',
    ])
    expect(select.value).toBe('2')
    button('发布评价').click()
    expect(submit).toHaveBeenCalledWith(expect.objectContaining({ semester: 2 }))
  })

  it('restores an automatic draft and only clears it after explicit confirmation', async () => {
    saveCourseReviewDraft(1, 42, null, {
      content: '<p>自动保存的评价</p>', anonymous: true, rating: 5, semester: 7,
      difficulty: 4, grade: 4, homework: 2, reward: 5, updatedAt: '',
    })
    await mount(null)
    expect(container.querySelector('textarea')?.value).toBe('<p>自动保存的评价</p>')
    expect(container.textContent).toContain('草稿已自动保存在当前浏览器')

    button('清空草稿').click()
    await flush()
    expect(container.querySelector('textarea')?.value).toBe('<p>自动保存的评价</p>')
    expect(loadCourseReviewDraft(1, 42, null)).not.toBeNull()

    button('确认清空').click()
    await flush()
    expect(container.querySelector('textarea')?.value).toBe('')
    expect(loadCourseReviewDraft(1, 42, null)).toBeNull()
  })
})
