import { expect, it, vi } from 'vitest'
import { createApp, defineComponent, h } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import type { CourseData } from '@/types/courseReview'
import CourseTeachers from './CourseTeachers.vue'

vi.mock('@/components/common/ShadcnAvatar.vue', () => ({
  default: defineComponent({
    props: { src: String },
    setup: (props, { slots }) => () => props.src ? h('img', { src: props.src }) : slots.fallback?.(),
  }),
}))

it('uses the teacher initial without a download request when no avatar is set', () => {
  const courseData: Pick<CourseData, 'teachers'> = {
    teachers: [
      { id: 1, name: '李老师', school: '文学院', course: [], avatar_uuid: null },
      { id: 2, name: '张老师', school: '文学院', course: [], avatar_uuid: 'portrait' },
    ],
  }
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [{ path: '/:pathMatch(.*)*', component: { render: () => null } }],
  })
  const host = document.createElement('div')
  const app = createApp(CourseTeachers, { courseData }).use(router)
  app.mount(host)
  try {
    const [first, second] = host.querySelectorAll('li')
    expect(first.querySelector('img')).toBeNull()
    expect(first.querySelector('a > div')?.textContent).toBe('李')
    expect(second.querySelector('img')?.getAttribute('src')).toBe('/api/download/portrait/')
  } finally {
    app.unmount()
  }
})
