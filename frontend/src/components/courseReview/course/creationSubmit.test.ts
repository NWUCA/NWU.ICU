import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, defineComponent, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import AddCourseModal from './AddCourseModal.vue'
import AddTeacherModal from './AddTeacherModal.vue'
import type { CourseMatch } from '@/types/api/courseReview/course'

const mocks = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), checkLoginStatus: vi.fn(), error: vi.fn(), success: vi.fn() }))
vi.mock('@/lib/requests', () => ({ api: { get: mocks.get, post: mocks.post } }))
vi.mock('@/lib/logins', () => ({ checkLoginStatus: mocks.checkLoginStatus }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: mocks.error, success: mocks.success }) }))
vi.mock('./_component/TeacherSelector.vue', () => ({ default: { render: () => null } }))

vi.mock('@/components/common/ShadcnSelect.vue', () => ({ default: defineComponent({
    props: ['value'], setup: props => () => h('span', { 'data-school': '' }, props.value),
  }) }))

let app: App | undefined
let container: HTMLDivElement

const flush = async () => {
  for (let i = 0; i < 10; i++) { await Promise.resolve(); await nextTick() }
}
const settle = async () => { await flush(); await vi.advanceTimersByTimeAsync(350); await flush() }
const dialog = () => document.body.querySelector<HTMLElement>('[role="dialog"]')!
const action = (label: string) => [...dialog().querySelectorAll('button')].find(button => button.textContent?.trim() === label)!
const schoolResponse = { status: 200, data: { contents: { schools: [{ id: 1, name: '数学学院' }] } } }
const matches = (results: CourseMatch[]) => ({ status: 200, content: { results } })
const existing: CourseMatch = { id: 8, name: '测试名称', classification: 'general', teachers: [{ id: 9, name: '测试教师' }] }

const mountModal = async (kind: 'course' | 'teacher') => {
  const router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/review/course', component: { render: () => null } },
    { path: '/review/course/:id', name: 'courseReviewItem', component: { render: () => null } },
  ] })
  await router.push('/review/course')
  const closed: boolean[] = []
  const added: unknown[] = []
  const props = {
    modelValue: true,
    initValue: { name: '测试名称', school: 1, classification: 'required' as const, teacher: { id: 9, name: '测试教师', school: '数学学院' } },
    'onUpdate:modelValue': (value: boolean) => closed.push(value),
    ...(kind === 'teacher' ? { onAdd: (value: unknown) => added.push(value) } : {}),
  }
  app = createApp({ render: () => kind === 'course' ? h(AddCourseModal, props) : h(AddTeacherModal, props) }).use(router)
  app.mount(container)
  await settle()
  return { router, closed, added }
}

const submit = async () => {
  dialog().querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
  await settle()
}

beforeEach(() => {
  vi.useFakeTimers()
  vi.resetAllMocks()
  mocks.get.mockImplementation(async ({ url }) => url === '/api/assessment/school/' ? schoolResponse : matches([]))
  mocks.checkLoginStatus.mockResolvedValue(true)
  container = document.createElement('div')
  document.body.append(container)
})

afterEach(() => {
  app?.unmount()
  app = undefined
  container.remove()
  document.body.style.overflow = ''
  vi.clearAllTimers()
  vi.useRealTimers()
})

describe.each(['course', 'teacher'] as const)('%s creation authentication', kind => {
  const action = kind === 'course' ? '添加课程' : '添加教师'

  it('does not send a creation request when the session has expired', async () => {
    await mountModal(kind)
    mocks.checkLoginStatus.mockResolvedValue(false)
    await submit()
    expect(mocks.post).not.toHaveBeenCalled()
    expect(mocks.error).toHaveBeenCalledWith(`请先登录后再${action}`)
    expect(dialog().textContent).toContain(`请先登录后再${action}`)
    expect(dialog().querySelector<HTMLInputElement>('input')?.value).toBe('测试名称')
  })

  it.each([401, 400])('handles a server login rejection (%i) without exposing raw error JSON', async status => {
    await mountModal(kind)
    mocks.post.mockResolvedValue({ status, errors: [{ field: 'login', err_code: 'not_login', err_msg: '尚未登录' }] })
    await submit()
    expect(mocks.post).toHaveBeenCalledTimes(1)
    expect(mocks.error).toHaveBeenCalledWith(`请先登录后再${action}`)
    expect(dialog().textContent).toContain(`请先登录后再${action}`)
    expect(dialog().textContent).not.toContain('err_code')
    expect(dialog().querySelector<HTMLInputElement>('input')?.value).toBe('测试名称')
  })

  it('keeps the successful creation flow for an authenticated session', async () => {
    const { router, closed, added } = await mountModal(kind)
    mocks.post.mockResolvedValue({ status: 200, data: { contents: { course_id: 42, teacher_id: 9 } } })
    await submit()
    expect(mocks.post).toHaveBeenCalledTimes(1)
    expect(mocks.success).toHaveBeenCalledWith(`${action}成功`)
    expect(closed).toEqual([false])
    if (kind === 'course') {
      expect(mocks.post).toHaveBeenCalledWith({ url: '/api/assessment/course/', query: {
        name: '测试名称', school: 1, classification: 'required', teacher_ids: [9],
      } })
      expect(router.currentRoute.value.path).toBe('/review/course/42')
    } else {
      expect(added).toEqual([{ id: 9, name: '测试名称', school: '数学学院' }])
    }
  })

  it('connects the footer submit button to its own form in the teleported dialog', async () => {
    await mountModal(kind)
    const form = dialog().querySelector('form')!
    const submitButton = dialog().querySelector<HTMLButtonElement>('button[type="submit"]')!
    expect(form.id).toBeTruthy()
    expect(submitButton.getAttribute('form')).toBe(form.id)
    expect(submitButton.form).toBe(form)
    expect(dialog().getAttribute('aria-modal')).toBe('true')
    expect(dialog().querySelector('h2')?.textContent).toBe(action)
  })
})

describe('course matches within a school', () => {
  it('debounces names and ignores a slower previous match even when fetch resolves after cancellation', async () => {
    let resolve!: (value: unknown) => void
    const pending = new Promise(done => { resolve = done })
    mocks.get.mockResolvedValueOnce(schoolResponse).mockReturnValueOnce(pending)
    await mountModal('course')
    const input = dialog().querySelector<HTMLInputElement>('input')!
    const type = async (name: string) => {
      input.value = name
      input.dispatchEvent(new Event('input'))
      await flush()
    }
    await type('数学')
    await vi.advanceTimersByTimeAsync(150)
    await type(' 数学分析  ')
    expect(mocks.get).toHaveBeenCalledTimes(2)
    expect(mocks.get.mock.calls[1][0].options.signal.aborted).toBe(true)
    await settle()
    expect(mocks.get).toHaveBeenLastCalledWith(expect.objectContaining({
      url: '/api/assessment/course/matches/', query: { school: 1, name: '数学分析' },
    }))
    resolve(matches([existing]))
    await flush()
    expect(dialog().textContent).not.toContain('查看已有课程')
  })

  it('allows a different combination even when the displayed teacher names are identical', async () => {
    mocks.get.mockResolvedValueOnce(schoolResponse).mockResolvedValueOnce(matches([
      { ...existing, classification: 'required', teachers: [{ id: 42, name: '测试教师' }] },
    ]))
    await mountModal('course')
    expect(dialog().textContent).toContain('授课教师不同可以继续添加')
    expect(dialog().textContent).toContain('必修课')
    mocks.post.mockResolvedValueOnce({ status: 200, data: { contents: { course_id: 43 } } })
    await submit()
    expect(mocks.post).toHaveBeenCalledWith(expect.objectContaining({ url: '/api/assessment/course/' }))
  })

  it.each(['general', ''])('offers correction instead of a duplicate with existing category "%s"', async classification => {
    mocks.get.mockResolvedValueOnce(schoolResponse).mockResolvedValueOnce(matches([{ ...existing, classification }]))
    const { router } = await mountModal('course')
    expect(dialog().textContent).toContain(classification ? '通识课' : '未分类')
    await submit()
    expect(mocks.post).not.toHaveBeenCalled()
    mocks.post.mockResolvedValueOnce({ status: 200 })
    action('申请改为必修课').click()
    await settle()
    expect(mocks.post).toHaveBeenCalledWith({
      url: '/api/assessment/course/:id/classification-request/', params: { id: 8 },
      query: { classification: 'required', expected_classification: classification, school: 1, name: existing.name, teacher_ids: [9] },
    })
    expect(dialog().textContent).toContain('分类更正申请已提交')
    expect(action('申请改为必修课')).toBeUndefined()
    action('查看已有课程').click()
    await settle()
    expect(router.currentRoute.value.path).toBe('/review/course/8')
  })

  it('rechecks a concurrent creation and an outdated correction without submitting twice', async () => {
    await mountModal('course')
    mocks.get.mockResolvedValueOnce(matches([existing]))
    mocks.post.mockResolvedValueOnce({ status: 400, errors: [{ err_code: 'course_has_exist' }] })
    await submit()
    expect(action('查看已有课程')).toBeDefined()
    mocks.get.mockResolvedValueOnce(matches([{ ...existing, classification: 'required' }]))
    mocks.post.mockResolvedValueOnce({ status: 409, errors: [{ err_msg: '现有分类已变化' }] })
    action('申请改为必修课').click()
    await settle()
    expect(dialog().textContent).toContain('现有分类已变化')
    expect(action('申请改为必修课')).toBeUndefined()
    expect(mocks.post).toHaveBeenCalledTimes(2)
  })

  it('can retry a failed lookup without losing the selected teacher', async () => {
    mocks.get.mockResolvedValueOnce(schoolResponse).mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce(matches([existing]))
    await mountModal('course')
    expect(dialog().textContent).toContain('暂时无法查看同名课程')
    action('重试').click()
    await settle()
    expect(action('查看已有课程')).toBeDefined()
    expect(dialog().textContent).toContain('教师一致')
    expect(mocks.post).not.toHaveBeenCalled()
  })
})

it('requires at least one teacher after removing the last preselected teacher', async () => {
  await mountModal('course')
  dialog().querySelector<HTMLButtonElement>('[aria-label="移除测试教师"]')!.click()
  await flush()
  await submit()
  expect(mocks.post).not.toHaveBeenCalled()
  expect(dialog().textContent).toContain('请至少选择一位授课教师')
  const trigger = dialog().querySelector('[aria-label="选择授课教师"]')!
  expect(trigger.getAttribute('aria-invalid')).toBe('true')
  expect(document.activeElement).toBe(trigger)
})

it('shows server teacher-list validation on the teacher field and retains the selection', async () => {
  await mountModal('course')
  mocks.post.mockResolvedValue({ status: 400, errors: [{ field: 'teacher_ids', err_code: 'invalid', err_msg: '教师信息无效，请重新选择' }] })
  await submit()
  expect(dialog().textContent).toContain('教师信息无效，请重新选择')
  expect(dialog().querySelector('[aria-label="已选授课教师"]')?.textContent).toContain('测试教师')
  const trigger = dialog().querySelector('[aria-label="选择授课教师"]')!
  expect(trigger.getAttribute('aria-invalid')).toBe('true')
  expect(document.activeElement).toBe(trigger)
})
