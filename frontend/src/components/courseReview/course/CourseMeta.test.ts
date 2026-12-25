import { expect, it, vi } from 'vitest'
import { createApp, h, nextTick, reactive, ref } from 'vue'
import type { CourseData } from '@/types/courseReview'
import CourseMeta from './CourseMeta.vue'
import { formatCourseRating } from '@/lib/reviewMetrics'

const mocks = vi.hoisted(() => ({ post: vi.fn(), error: vi.fn() }))
vi.mock('@/lib/requests', () => ({ api: { post: mocks.post } }))
vi.mock('@/lib/useUser', () => ({ useUser: () => ({ isLoggedIn: ref(true) }) }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: mocks.error }) }))
vi.mock('@/components/common/ShadcnTooltip.vue', () => ({ default: { render: () => null } }))
vi.mock('@/components/common/ShadcnRating.vue', () => ({ default: { render: () => null } }))

it('rounds half tenths up in the course and teacher directories', () => {
  expect(formatCourseRating(3.25)).toBe('3.3')
  expect(formatCourseRating(4.35)).toBe('4.4')
})

it('restores course vote buttons after a network error and sends the desired state on retry', async () => {
  mocks.post.mockRejectedValueOnce(new Error('offline')).mockResolvedValueOnce({
    status: 200, content: { like: { like: 4, dislike: 0 }, user_option: 1 },
  })
  const course = reactive({ id: 42, semester: [], like: { like: 3, dislike: 0, user_option: 0 } } as unknown as CourseData)
  const reload = vi.fn()
  const host = document.createElement('div')
  const app = createApp({ render: () => h(CourseMeta, { courseData: course, loading: false, onReloadData: reload }) })
  app.mount(host)
  try {
    const button = host.querySelector('button')!
    button.click()
    await Promise.resolve()
    await nextTick()
    expect(reload).toHaveBeenCalledOnce()
    expect(mocks.error).toHaveBeenCalledOnce()
    expect(button.disabled).toBe(false)
    button.click()
    await Promise.resolve()
    await nextTick()
    expect(mocks.post).toHaveBeenLastCalledWith({
      url: '/api/assessment/course/like/', query: { course_id: 42, like: '1', selected: true },
    })
    expect(button.getAttribute('aria-pressed')).toBe('true')
    expect(course.like.like).toBe(4)
  } finally {
    app.unmount()
  }
})
