import { expect, it, vi } from 'vitest'
import { createApp, nextTick, reactive } from 'vue'
import { createMemoryHistory, createRouter } from 'vue-router'
import type { CourseData } from '@/types/courseReview'
import CourseTeachers from './CourseTeachers.vue'

it('shows the initial both for an unset avatar and after clearing a loaded portrait', async () => {
  const images: HTMLImageElement[] = []
  vi.stubGlobal('Image', class {
    constructor() {
      const image = document.createElement('img')
      images.push(image)
      return image
    }
  })
  const courseData = reactive<Pick<CourseData, 'teachers'>>({
    teachers: [
      { id: 1, name: '李老师', school: '文学院', course: [], avatar_uuid: null },
      { id: 2, name: '张老师', school: '文学院', course: [], avatar_uuid: 'portrait' },
    ],
  })
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [{ path: '/:pathMatch(.*)*', component: { render: () => null } }],
  })
  const host = document.createElement('div')
  const app = createApp(CourseTeachers, { courseData }).use(router)
  try {
    app.mount(host)
    await nextTick()
    const [first, second] = host.querySelectorAll('li')
    expect(first.querySelector('img')).toBeNull()
    expect(first.querySelector('a > span')?.textContent).toBe('李')
    expect(second.querySelector('img')?.getAttribute('src')).toBe('/api/download/portrait/')
    expect(images).toHaveLength(1)
    images[0].dispatchEvent(new Event('load'))
    await nextTick()
    expect(second.querySelector('a > span')?.textContent).toBe('')

    courseData.teachers[1].avatar_uuid = null
    await nextTick()
    expect(second.querySelector('img')).toBeNull()
    expect(second.querySelector('a > span')?.textContent).toBe('张')
    expect(images).toHaveLength(1)
  } finally {
    app.unmount()
    vi.unstubAllGlobals()
  }
})
