import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, nextTick, type App } from 'vue'
import Likes from './Likes.vue'
import { createMemoryHistory, createRouter } from 'vue-router'

const mocks = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), error: vi.fn() }))
vi.mock('@/lib/requests', () => ({ api: { get: mocks.get, post: mocks.post } }))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ error: mocks.error }) }))
vi.mock('@/components/tinyComponents/Time.vue', () => ({ default: { render: () => null } }))

let app: App | undefined
let container: HTMLDivElement

const flush = async () => {
  for (let index = 0; index < 5; index += 1) {
    await Promise.resolve()
    await nextTick()
  }
}

beforeEach(() => {
  vi.clearAllMocks()
  mocks.get.mockResolvedValue({
    status: 200,
    content: {
      page: 1,
      max_page: 1,
      count: 2,
      results: [
        {
          id: 1,
          version: '100',
          like: { like: 3, dislike: 0 },
          datetime: '2026-09-22T00:00:00Z',
          raw_info: {
            course: { id: 7, name: '课程 A' },
            raw_post: { classify: 'review', id: 41, content: '评价内容' },
          },
        },
        {
          id: 2,
          version: '200',
          like: { like: 2, dislike: 1 },
          datetime: '2026-09-22T00:00:00Z',
          raw_info: {
            course: { id: 8, name: '课程 B' },
            raw_post: { classify: 'reply', id: 52, content: '回复内容' },
          },
        },
      ],
    },
  })
  mocks.post.mockResolvedValue({ status: 200, content: { updated: 2 } })
  container = document.createElement('div')
  document.body.append(container)
})

afterEach(() => {
  app?.unmount()
  app = undefined
  container.remove()
})

describe('like notification targets', () => {
  it('links course likes to the exact review or reply', async () => {
    const router = createRouter({ history: createMemoryHistory(), routes: [{ path: '/message/likes', component: Likes }] })
    await router.push('/message/likes')
    app = createApp(Likes).use(router)
    app.mount(container)
    await flush()

    expect(mocks.post).toHaveBeenCalledWith({
      url: '/api/message/notifications/read/',
      query: { ids: [1, 2], versions: { 1: '100', 2: '200' } },
    })
    const detailTargets = Array.from(container.querySelectorAll<HTMLAnchorElement>('a'))
      .filter(anchor => anchor.textContent?.includes('查看详情'))
      .map(anchor => anchor.getAttribute('href'))
    expect(detailTargets).toEqual([
      '/review/course/7#review-41',
      '/review/course/8#reply-52',
    ])
  })
})
