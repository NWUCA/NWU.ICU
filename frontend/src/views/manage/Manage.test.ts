import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, nextTick, type App } from 'vue'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'

import Manage from './Manage.vue'
import ResourceTools from '@/components/manage/ResourceTools.vue'
import ShadcnFeedbackProvider from '@/components/common/ShadcnFeedbackProvider.vue'
import { api } from '@/lib/requests'
import type { MonitoringReport } from '@/types/api/management'
import {
  browserSupportsWebAuthn,
  startAuthentication,
  startRegistration,
} from '@simplewebauthn/browser'

const messageSuccess = vi.fn()
const fileManagerSetup = vi.fn()

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn(), put: vi.fn(), delete: vi.fn() } }))
vi.mock('@simplewebauthn/browser', () => ({
  browserSupportsWebAuthn: vi.fn(),
  startAuthentication: vi.fn(),
  startRegistration: vi.fn(),
}))
vi.mock('@/lib/useShadcnToast', () => ({ useShadcnToast: () => ({ success: messageSuccess }) }))
vi.mock('@/components/manage/ResourceFileManager.vue', () => ({
  default: {
    props: ['canReviewUploads'],
    emits: ['session-expired'],
    setup: (props: { canReviewUploads: boolean }, { emit }: { emit: (event: string) => void }) => {
      fileManagerSetup()
      return () => h('section', { 'aria-label': '资料文件管理' }, h(ResourceTools, {
        path: '/', canManageFiles: true, canReviewUploads: props.canReviewUploads,
        onSessionExpired: () => emit('session-expired'),
      }))
    },
  },
}))
vi.mock('@/components/guestbook/GuestbookEditor.vue', () => ({
  default: {
    props: ['modelValue'],
    emits: ['update:modelValue'],
    setup: (props: { modelValue: string }, { emit }: { emit: (event: string, value: string) => void }) => () => h('textarea', {
      'aria-label': '公告正文',
      value: props.modelValue,
      onInput: (event: Event) => emit('update:modelValue', (event.target as HTMLTextAreaElement).value),
    }),
  },
}))

// Compile the real panels once during collection. Manage still imports them
// on demand, and vi.doMock can intercept those imports in the loading tests.
await Promise.all([
  import('./ReportPanel.vue'),
  import('./MonitoringPanel.vue'),
  import('./UploadReviewPanel.vue'),
  import('./NotificationPanel.vue'),
  import('./AnnouncementPanel.vue'),
  import('./AboutPanel.vue'),
])

const baseSession = {
  passkey_enrolled: true,
  passkey_count: 1,
  elevated: false,
  elevated_until: null,
  permissions: {
    moderate_reports: true,
    publish_announcements: true,
    review_resource_uploads: true,
    manage_telegram_notifications: true,
  },
}

const notificationChannels = [
  { id: 'telegram', label: 'Telegram', target: '已配置的管理群组', unavailable: null },
  { id: 'email', label: '邮箱', target: '当前管理员的邮箱', unavailable: null },
]

const announcementEntry = {
  id: 91,
  root_id: null,
  parent_id: null,
  title: '原公告',
  content: '<p>原正文</p>',
  anonymous: false,
  is_deleted: false,
  created_at: '2026-09-20T00:00:00Z',
  updated_at: '2026-09-21T00:00:00Z',
  priority: 20,
  is_visible: true,
  like_count: 0,
  reply_count: 0,
  children_count: 0,
  author: { id: 1, nickname: '管理员', avatar: null },
  is_me: false,
  liked_by_me: false,
}

const flush = async () => {
  for (let index = 0; index < 30; index += 1) {
    await Promise.resolve()
    await nextTick()
  }
  if (container.querySelector('[aria-label="正在加载管理面板"]')) {
    await vi.dynamicImportSettled()
    await nextTick()
  }
}

let app: App | undefined
let container: HTMLDivElement
const originalScroll = Object.getOwnPropertyDescriptor(Element.prototype, 'scrollIntoView')
const waitOptions = { timeout: 2_000, interval: 10 }

const mountManage = async (location = '', previousLocation?: string) => {
  const router = createRouter({
    history: createMemoryHistory(),
    routes: [{
      path: '/manage/:section(uploads|announcements|files|notifications|reports|monitoring|about)?',
      name: 'manage', component: Manage, meta: { pageTitle: '管理员面板', isManagement: true },
    }],
  })
  if (previousLocation) await router.push(`/manage${previousLocation}`)
  await router.push(`/manage${location}`)
  app = createApp({ render: () => h(ShadcnFeedbackProvider, null, { default: () => h(RouterView) }) }).use(router)
  app.mount(container)
  await flush()
  return router
}

const findButton = (text: string) => [...container.querySelectorAll('button')]
  .find(button => button.textContent?.includes(text)) as HTMLButtonElement
const findExactButton = (text: string) => [...container.querySelectorAll('button')]
  .find(button => button.textContent?.trim() === text) as HTMLButtonElement
const filter = (label: string) => container.querySelector<HTMLElement>(`[role="combobox"][aria-label="${label}"]`)!
const selectFilter = async (label: string, optionLabel: string) => {
  const trigger = filter(label)
  trigger.focus()
  trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowDown', bubbles: true, cancelable: true }))
  let option: HTMLElement | undefined
  await vi.waitFor(() => {
    option = [...document.body.querySelectorAll<HTMLElement>('[data-shadcn-select-menu] [role="option"]')]
      .find(candidate => candidate.textContent?.trim() === optionLabel)
    expect(option).toBeDefined()
  }, waitOptions)
  if (!option) throw new Error(`Missing option: ${label} / ${optionLabel}`)
  option.focus()
  option.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }))
  await vi.waitFor(() => {
    expect(document.body.querySelector('[data-shadcn-select-menu]')).toBeNull()
    expect(document.activeElement).toBe(trigger)
  }, waitOptions)
  await flush()
}
const confirmation = (title: string) => document.body.querySelector<HTMLElement>(`[role="dialog"][aria-label="${title}"]`)
const confirmAction = async (title: string, buttonLabel: string) => {
  await vi.waitFor(() => expect(confirmation(title)).not.toBeNull(), waitOptions)
  const button = [...confirmation(title)!.querySelectorAll<HTMLButtonElement>('button')]
    .find(candidate => candidate.textContent?.trim() === buttonLabel)!
  button.click()
  await vi.waitFor(() => expect(confirmation(title)).toBeNull(), waitOptions)
  await flush()
}

const deferred = <T>() => {
  let resolve!: (value: T) => void
  const promise = new Promise<T>((promiseResolve) => { resolve = promiseResolve })
  return { promise, resolve }
}

beforeEach(() => {
  vi.clearAllMocks()
  vi.stubGlobal('ResizeObserver', class { observe() {} unobserve() {} disconnect() {} })
  Element.prototype.scrollIntoView = vi.fn()
  container = document.createElement('div')
  document.body.append(container)
  vi.mocked(api.get).mockReset().mockResolvedValue({ status: 200, content: baseSession } as never)
  vi.mocked(api.post).mockReset()
  vi.mocked(api.put).mockReset()
  vi.mocked(api.delete).mockReset()
  vi.mocked(browserSupportsWebAuthn).mockReturnValue(true)
})

describe('management list request ordering', () => {
  const reports = (status: string) => ({ status: 200, content: { page: 1, max_page: 1, results: [{
    id: 1, status, reason: 'spam', created_at: '', entry: { board: 'guestbook', content: `${status}举报`, author: {} }, reporter: {},
  }] } })
  const uploads = (status: string) => ({ status: 200, content: { page: 1, max_page: 1, results: [{
    id: 1, status, uploaded_by: { nickname: `${status}投稿` }, files: [], target_path: '/课程', resource_url: '',
  }] } })
  const statusLabels: Record<string, string> = {
    pending: '待处理', dismissed: '已驳回', removed: '已移除', rejected: '已拒绝', approved: '已通过',
  }
  const selectStatus = async (status: string) => {
    const label = filter('举报状态') ? '举报状态' : '审核状态'
    await selectFilter(label, statusLabels[status])
  }
  const dismissFirstReport = async () => {
    const note = container.querySelector<HTMLInputElement>('input[aria-label="举报 1 的处理说明"]')!
    note.value = '已检查'
    note.dispatchEvent(new Event('input'))
    await nextTick()
    findExactButton('驳回举报').click()
    expect(api.post).toHaveBeenCalledOnce()
  }
  for (const [tab, response, first, second] of [
    ['reports', reports, 'dismissed', 'removed'], ['uploads', uploads, 'rejected', 'approved'],
  ] as const) {
    it(`keeps ${tab} results for the latest filter and ignores stale errors`, async () => {
      vi.mocked(api.get).mockImplementation(async ({ url }) => (url === '/api/management/session/'
        ? { status: 200, content: { ...baseSession, elevated: true } } : response('pending')) as never)
      await mountManage(`?tab=${tab}`)
      const old = deferred<ReturnType<typeof response>>()
      const latest = deferred<ReturnType<typeof response>>()
      vi.mocked(api.get).mockReturnValueOnce(old.promise as never).mockReturnValueOnce(latest.promise as never)
      await selectStatus(first); await selectStatus(second)
      old.resolve(response(first)); await flush()
      expect(container.querySelector('[role="status"][aria-busy="true"]')).not.toBeNull()
      latest.resolve(response(second)); await flush()
      expect(container.textContent).toContain(`${second}${tab === 'reports' ? '举报' : '投稿'}`)
      expect(container.textContent).not.toContain(`${first}${tab === 'reports' ? '举报' : '投稿'}`)
      let rejectOld!: (error: Error) => void
      vi.mocked(api.get).mockReturnValueOnce(new Promise((_resolve, reject) => { rejectOld = reject }) as never)
        .mockResolvedValueOnce(response(second) as never)
      await selectStatus(first); await selectStatus(second)
      rejectOld(new Error('stale failure')); await flush()
      expect(container.textContent).not.toContain('stale failure')
      expect(filter(tab === 'reports' ? '举报状态' : '审核状态').textContent).toContain(statusLabels[second])
    })
  }

  it('shows the rejection on the old submission and clears the decision on resubmission', async () => {
    let revision = 1
    vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      const status = (query as { status?: string } | undefined)?.status || 'pending'
      const row = { ...uploads(status).content.results[0], revision, rejection_reason: status === 'rejected' ? '目录错误' : '' }
      return { status: 200, content: { page: 1, max_page: 1, results: [row] } } as never
    })
    await mountManage('?tab=uploads')
    const reason = () => container.querySelector<HTMLInputElement>('article input[maxlength="2000"]')!
    reason().value = '目录错误'
    reason().dispatchEvent(new Event('input'))
    await flush()
    await selectFilter('审核状态', '已拒绝')
    expect(container.textContent).toContain('拒绝理由：目录错误')
    revision++
    await selectFilter('审核状态', '待审核')
    expect(reason().value).toBe('')
    findExactButton('拒绝').click()
    await flush()
    expect(api.post).not.toHaveBeenCalled()
    expect(container.textContent).toContain('拒绝投稿时必须填写理由')
  })

  it('ignores a report response after switching to uploads', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => (url === '/api/management/session/'
      ? { status: 200, content: { ...baseSession, elevated: true } } : reports('pending')) as never)
    await mountManage('?tab=reports')
    const old = deferred<ReturnType<typeof reports>>()
    const latest = deferred<ReturnType<typeof uploads>>()
    vi.mocked(api.get).mockReturnValueOnce(old.promise as never).mockReturnValueOnce(latest.promise as never)
    await selectStatus('dismissed')
    findButton('文件审核').click(); await flush()
    old.resolve(reports('dismissed')); await flush()
    expect(container.querySelector('[role="status"][aria-busy="true"]')).not.toBeNull()
    latest.resolve(uploads('approved')); await flush()
    expect(container.textContent).toContain('approved投稿')
  })

  it('cancels the notification read without clearing the next list or exposing a stale failure', async () => {
    const old = deferred<{ status: number }>()
    const latest = deferred<ReturnType<typeof uploads>>()
    let signal: AbortSignal | null | undefined
    vi.mocked(api.get).mockImplementation(async ({ url, options, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      if (url === '/api/management/notifications/channels/') return { status: 200, content: { channels: notificationChannels } } as never
      if (url === '/api/management/notifications/telegram/') {
        signal = options?.signal
        return old.promise as never
      }
      if ((query as { pageSize?: number } | undefined)?.pageSize === 10) return latest.promise as never
      return { status: 200, content: { count: 0 } } as never
    })
    await mountManage('/notifications')
    expect(signal?.aborted).toBe(false)
    findExactButton('文件审核').click()
    await flush()
    expect(signal?.aborted).toBe(true)
    old.resolve({ status: 500 })
    await flush()
    expect(container.textContent).not.toContain('通知设置加载失败')
    expect(container.querySelector('[role="status"][aria-busy="true"]')).not.toBeNull()
    latest.resolve(uploads('pending'))
    await flush()
    expect(container.textContent).toContain('pending投稿')
  })

  it('disables saving incomplete notification settings and only retries the current section', async () => {
    const settings = { user_registration_enabled: true, guestbook_entry_enabled: true, course_review_enabled: false, reply_enabled: true }
    let loaded = false
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      if (url === '/api/management/notifications/telegram/') return { status: 200, content: loaded ? settings : {} } as never
      return { status: 200, content: { channels: notificationChannels, count: 0 } } as never
    })
    await mountManage('/notifications')
    expect(findExactButton('保存设置').disabled).toBe(true)
    expect(container.textContent).toContain('通知设置响应不完整')
    loaded = true
    findExactButton('重试').click()
    await flush()
    expect(findExactButton('保存设置').disabled).toBe(false)
    expect(container.querySelectorAll('[role="switch"]')).toHaveLength(4)
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: {} } as never)
    findExactButton('保存设置').click()
    await flush()
    expect(container.textContent).not.toContain('设置已保存')
    expect(container.textContent).toContain('通知设置响应不完整')
  })

  it('does not let a late moderation write replace the active upload list or its error state', async () => {
    const write = deferred<{ status: number }>()
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return (url === '/api/management/reports/' ? reports('pending') : uploads('pending')) as never
    })
    vi.mocked(api.post).mockReturnValueOnce(write.promise as never)
    await mountManage('/reports')
    await dismissFirstReport()
    findExactButton('文件审核').click()
    await flush()
    write.resolve({ status: 500 })
    await flush()
    expect(container.textContent).toContain('pending投稿')
    expect(container.textContent).not.toContain('处理举报失败')
  })

  it.each([200, 409])('refreshes the current filter when a report decision finishes with %i after the read', async status => {
    const decision = deferred<{ status: number }>()
    let resolved = false
    vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      const filters = query as { status?: string; board?: string } | undefined
      if (filters?.status !== 'dismissed') return reports('pending') as never
      const list = reports('dismissed')
      if (!resolved || filters.board !== 'guestbook') list.content.results = []
      return list as never
    })
    vi.mocked(api.post).mockReturnValueOnce(decision.promise as never)
    await mountManage('/reports')
    await dismissFirstReport()
    await selectFilter('举报来源', '留言板')
    await selectStatus('dismissed')
    expect(container.textContent).toContain('没有符合条件的举报')

    resolved = true
    decision.resolve({ status })
    await flush()
    expect(filter('举报状态').textContent).toContain('已驳回')
    expect(container.textContent).toContain('dismissed举报')
  })

  it('does not let an earlier decision interrupt pagination to another report page', async () => {
    const decision = deferred<{ status: number }>()
    const next = deferred<ReturnType<typeof reports>>()
    const first = reports('pending')
    first.content.max_page = 2
    let resolved = false
    vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      if ((query as { page?: number } | undefined)?.page === 2) {
        if (!resolved) return next.promise as never
        const second = reports('页面二')
        second.content.page = 2
        second.content.max_page = 2
        return second as never
      }
      return first as never
    })
    vi.mocked(api.post).mockReturnValueOnce(decision.promise as never)
    await mountManage('/reports')
    await dismissFirstReport()
    container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click()
    await flush()
    resolved = true
    decision.resolve({ status: 200 })
    await flush()
    next.resolve(reports('过期'))
    await flush()
    expect(container.textContent).toContain('页面二举报')
    expect(container.textContent).not.toContain('过期举报')
  })

  it('keeps the error for a second upload when the first approval refreshes the same list', async () => {
    const approvals = [deferred<{ status: number }>(), deferred<{ status: number }>()]
    const items = [1, 2].map(id => ({ ...uploads('pending').content.results[0], id, revision: 1 }))
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return { status: 200, content: { page: 1, max_page: 1, count: items.length, results: [...items] } } as never
    })
    vi.mocked(api.post).mockReturnValueOnce(approvals[0].promise as never).mockReturnValueOnce(approvals[1].promise as never)
    await mountManage('/uploads')
    const buttons = [...container.querySelectorAll('article button')].filter(b => b.textContent?.trim() === '通过并发布')
    for (const button of buttons) (button as HTMLButtonElement).click()
    expect(api.post).toHaveBeenCalledTimes(2)
    items.shift()
    approvals[0].resolve({ status: 200 })
    await flush()
    approvals[1].resolve({ status: 500 })
    await flush()
    expect(container.textContent).toContain('审核投稿失败')
  })

  it('preserves report filters through shared pagination and resets the page when a filter changes', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      const filters = query as { status?: string; page?: number } | undefined
      const result = reports(filters?.status ?? 'pending')
      return { ...result, content: { ...result.content, page: filters?.page ?? 1, max_page: 3 } } as never
    })
    await mountManage('?tab=reports')
    await selectFilter('举报来源', '公告回复')
    await selectFilter('举报状态', '已移除')
    container.querySelector<HTMLButtonElement>('button[aria-label="下一页"]')!.click()
    await flush()
    expect(api.get).toHaveBeenLastCalledWith({
      options: { signal: expect.any(AbortSignal) },
      url: '/api/management/reports/', query: { status: 'removed', board: 'announcement', page: 2, pageSize: 10 },
    })
    expect(container.querySelector('[aria-current="page"]')?.getAttribute('aria-label')).toBe('第 2 页')
    await selectFilter('举报状态', '待处理')
    expect(api.get).toHaveBeenLastCalledWith({
      options: { signal: expect.any(AbortSignal) },
      url: '/api/management/reports/', query: { status: 'pending', board: 'announcement', page: 1, pageSize: 10 },
    })
    expect(container.querySelector('[aria-current="page"]')?.getAttribute('aria-label')).toBe('第 1 页')
    expect(filter('举报来源').textContent).toContain('公告回复')
  })
})

afterEach(() => {
  app?.unmount()
  app = undefined
  container.remove()
  if (originalScroll) Object.defineProperty(Element.prototype, 'scrollIntoView', originalScroll)
  else Reflect.deleteProperty(Element.prototype, 'scrollIntoView')
  vi.unstubAllGlobals()
})

describe('management navigation and pending indicators', () => {
  const emptyList = { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } }
  const dot = (kind: 'reports' | 'uploads') => container.querySelector<HTMLElement>(`[data-pending-dot="${kind}"]`)
  const pendingRequests = () => vi.mocked(api.get).mock.calls.map(([request]) => request)
    .filter(request => (request.query as { pageSize?: number } | undefined)?.pageSize === 1)

  it('orders the permitted menus, defaults to file review and keeps pending dots independent of list filters', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: {
        ...baseSession, elevated: true, permissions: { ...baseSession.permissions, manage_resource_files: true },
      } } as never
      if ((query as { pageSize?: number } | undefined)?.pageSize === 1) {
        return { ...emptyList, content: { ...emptyList.content, count: url === '/api/management/reports/' ? 3 : 2 } } as never
      }
      return emptyList as never
    })
    await mountManage()
    const navigation = container.querySelector('nav[aria-label="管理功能"]')!
    expect([...navigation.querySelectorAll('button')].map(button => button.textContent?.trim())).toEqual([
      '文件审核', '公告管理', '资料管理', '通知设置', '举报处理', '关于本站',
    ])
    expect(findExactButton('文件审核').getAttribute('aria-pressed')).toBe('true')
    expect(dot('reports')?.getAttribute('aria-label')).toBe('有待处理举报')
    expect(dot('reports')?.closest('button')).toBe(findExactButton('举报处理'))
    expect(dot('uploads')?.getAttribute('aria-label')).toBe('有待审核文件')
    expect(dot('uploads')?.closest('button')).toBe(findExactButton('文件审核'))
    expect(pendingRequests()).toEqual(expect.arrayContaining([
      { url: '/api/management/reports/', query: { status: 'pending', page: 1, pageSize: 1 } },
      { url: '/api/management/uploads/', query: { status: 'pending', page: 1, pageSize: 1 } },
    ]))
    expect(pendingRequests()).toHaveLength(2)

    await selectFilter('审核状态', '已通过')
    expect(dot('uploads')).not.toBeNull()
    findExactButton('举报处理').click()
    await flush()
    await selectFilter('举报状态', '已驳回')
    expect(dot('reports')).not.toBeNull()
    expect(pendingRequests()).toHaveLength(2)
  })

  it.each([
    { label: 'before Passkey verification', elevated: false, reports: true, uploads: true, expected: [] },
    { label: 'without either moderation permission', elevated: true, reports: false, uploads: false, expected: [] },
    { label: 'with only report permission', elevated: true, reports: true, uploads: false, expected: ['/api/management/reports/'] },
    { label: 'with only upload permission', elevated: true, reports: false, uploads: true, expected: ['/api/management/uploads/'] },
  ])('requests pending indicators only when authorized $label', async ({ elevated, reports, uploads, expected }) => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: {
        ...baseSession, elevated, permissions: {
          moderate_reports: reports, review_resource_uploads: uploads, publish_announcements: false,
          manage_resource_files: false, manage_telegram_notifications: false,
        },
      } } as never
      return { ...emptyList, content: { ...emptyList.content, count: 1 } } as never
    })
    await mountManage()
    expect(pendingRequests().map(request => request.url).sort()).toEqual(expected)
    expect(Boolean(dot('reports'))).toBe(elevated && reports)
    expect(Boolean(dot('uploads'))).toBe(elevated && uploads)
    if (elevated && (reports || uploads)) {
      expect(findExactButton(uploads ? '文件审核' : '举报处理').getAttribute('aria-pressed')).toBe('true')
    }
  })

  it('falls back to the first permitted menu in the new order', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => (url === '/api/management/session/'
      ? { status: 200, content: { ...baseSession, elevated: true, permissions: {
        ...baseSession.permissions, review_resource_uploads: false,
      } } } : emptyList) as never)
    await mountManage('?tab=uploads')
    expect(findExactButton('文件审核')).toBeUndefined()
    expect(findExactButton('公告管理').getAttribute('aria-pressed')).toBe('true')
    expect(findExactButton('举报处理').getAttribute('aria-pressed')).toBe('false')
    expect(filter('公告状态')).not.toBeNull()
  })

  it('refreshes each pending dot after completing the last item without clearing the other dot', async () => {
    let pendingReports = 1
    let pendingUploads = 1
    const report = { id: 1, status: 'pending', reason: 'spam', created_at: '',
      entry: { board: 'guestbook', content: '待处理举报内容', author: {} }, reporter: {} }
    const upload = { id: 42, revision: 1, status: 'pending', target_path: '/courses', total_size_display: '1 KB',
      uploaded_by: { nickname: '投稿人', username: 'student' }, files: [], publish_error: '' }
    vi.mocked(api.get).mockImplementation(async ({ url, query }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      const isReport = url === '/api/management/reports/'
      const count = isReport ? pendingReports : pendingUploads
      const isIndicator = (query as { pageSize?: number } | undefined)?.pageSize === 1
      return { ...emptyList, content: { ...emptyList.content, count, results: isIndicator || !count ? [] : [isReport ? report : upload] } } as never
    })
    vi.mocked(api.post).mockImplementation(async ({ url }) => {
      if (url === '/api/management/uploads/:id/') {
        pendingUploads = 0
        return { status: 200, content: { upload_request: { ...upload, status: 'approved' } } } as never
      }
      pendingReports = 0
      return { status: 200, content: {} } as never
    })
    await mountManage()
    expect(dot('reports')).not.toBeNull()
    expect(dot('uploads')).not.toBeNull()
    findExactButton('通过并发布').click()
    await flush()
    expect(dot('uploads')).toBeNull()
    expect(dot('reports')).not.toBeNull()

    findExactButton('举报处理').click()
    await flush()
    const note = container.querySelector<HTMLInputElement>('input[aria-label="举报 1 的处理说明"]')!
    note.value = '经核查不属于违规内容'
    note.dispatchEvent(new Event('input', { bubbles: true }))
    await nextTick()
    findExactButton('驳回举报').click()
    await flush()
    expect(api.post).toHaveBeenCalledWith({ url: '/api/management/reports/:id/resolve/', params: { id: 1 },
      query: { decision: 'dismiss', note: '经核查不属于违规内容' } })
    expect(dot('reports')).toBeNull()
    expect(dot('uploads')).toBeNull()
    expect(pendingRequests().filter(request => request.url === '/api/management/reports/')).toHaveLength(2)
    expect(pendingRequests().filter(request => request.url === '/api/management/uploads/')).toHaveLength(2)
  })
})

describe('frontend monitoring', () => {
  const session = { ...baseSession, elevated: true, permissions: { view_monitoring: true, moderate_reports: true } }
  const empty = { today_errors: 0, releases: [], errors: [] }
  const last_at = '2026-12-26T18:24:10Z'
  const release = '8cb12ade52bb0000000000000000000000000000'
  const report: MonitoringReport = {
    today_errors: 4,
    releases: [
      { release, last_at, errors: 8, load: { samples: 23, p75_ms: 713 }, route: { samples: 15, p75_ms: 0 }, directory: { samples: 0, p75_ms: null } },
      { release: 'unknown', last_at, errors: 0, load: { samples: 0, p75_ms: null }, route: { samples: 0, p75_ms: null }, directory: { samples: 11, p75_ms: 42 } },
    ],
    errors: [
      { release, last_at, page: '/disk', browser: 'Firefox/130', error_type: 'TypeError', chunk: 'xY123456', line: 12, col: 219, count: 7 },
      { release, last_at, page: '/', browser: 'Chrome/159', error_type: 'TypeError', chunk: 'unknown', line: 0, col: 0, count: 1,
        context: { source: 'router', category: 'module', target_page: '/review/course', asset: 'A1b2c3_X', mounted: true } },
    ],
  }
  const monitorReads = () => vi.mocked(api.get).mock.calls.filter(([arg]) => arg.url === '/api/management/monitoring/')
  beforeEach(() => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: session } as never
      if (url === '/api/management/monitoring/') return { status: 200, content: report } as never
      return { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } } as never
    })
  })

  it('loads on demand and distinguishes missing samples from a zero duration', async () => {
    const router = await mountManage('/reports')
    expect(monitorReads()).toHaveLength(0)
    findExactButton('前端监控').click()
    await flush()
    expect(router.currentRoute.value.path).toBe('/manage/monitoring')
    expect(monitorReads()).toHaveLength(1)
    expect(container.textContent).toContain('今日报错 4 次')
    const versions = container.querySelector('[aria-label="版本对比"]')!
    expect(versions.querySelectorAll('li')).toHaveLength(2)
    expect(versions.querySelector('code')?.title).toBe(release)
    for (const value of ['未标记', '713 ms', '23 个样本', '0 ms', '—', '42 ms']) expect(versions.textContent).toContain(value)
    const issue = container.querySelector('[aria-label="错误详情"] li')!
    for (const value of ['TypeError', '/disk', 'Firefox 130', '7 次', 'xY123456', '第 12 行', '第 219 列', '8cb12ade52bb']) {
      expect(issue.textContent).toContain(value)
    }
    expect(issue.querySelector('time')?.dateTime).toBe(last_at)
    expect(issue.querySelector('time')?.textContent).toContain('02:24:10')
    const navigation = container.querySelector('[aria-label="错误详情"] li:last-child')!
    for (const value of ['模块加载失败', 'A1b2c3_X', '路由', '挂载后', '/review/course']) {
      expect(navigation.textContent).toContain(value)
    }
  })

  it('retries a failed load, shows empty data and cancels refresh after switching sections', async () => {
    const first = deferred<{ status: number }>()
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: session } as never
      if (url === '/api/management/monitoring/') return first.promise as never
      return { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } } as never
    })
    const router = await mountManage('/monitoring')
    expect(container.querySelector('[aria-label="正在加载前端监控"]')).not.toBeNull()
    first.resolve({ status: 500 })
    await flush()
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('前端监控加载失败')
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: empty } as never)
    findExactButton('重试').click()
    await flush()
    expect(container.textContent).toContain('暂无版本数据')
    expect(container.textContent).toContain('近 30 天未收到前端报错')
    const late = deferred<{ status: number }>()
    vi.mocked(api.get).mockReturnValueOnce(late.promise as never)
    findExactButton('刷新').click()
    await flush()
    const signal = monitorReads().at(-1)![0].options?.signal
    expect(signal?.aborted).toBe(false)
    await router.push('/manage/reports')
    await flush()
    expect(signal?.aborted).toBe(true)
    late.resolve({ status: 403 })
    await flush()
    expect(vi.mocked(api.get).mock.calls.filter(([arg]) => arg.url === '/api/management/session/')).toHaveLength(1)
  })

  it('requires a verified Passkey and removes results on expiry', async () => {
    vi.mocked(api.get).mockResolvedValueOnce({ status: 200, content: { ...session, elevated: false } } as never)
    await mountManage('/monitoring')
    expect(monitorReads()).toHaveLength(0)
    vi.mocked(startAuthentication).mockResolvedValueOnce({ id: 'credential' } as never)
    vi.mocked(api.post).mockResolvedValue({ status: 200, content: {} } as never)
    findExactButton('验证 Passkey').click()
    await flush()
    expect(container.textContent).toContain('TypeError')
    vi.mocked(api.get).mockResolvedValueOnce({ status: 403 } as never)
      .mockResolvedValueOnce({ status: 200, content: { ...session, elevated: false } } as never)
    findExactButton('刷新').click()
    await flush()
    expect(container.textContent).toContain('使用 Passkey 继续')
    expect(container.textContent).not.toContain('TypeError')
  })
})

describe('management section routes', () => {
  beforeEach(() => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: {
        ...baseSession, elevated: true, permissions: { ...baseSession.permissions, manage_resource_files: true },
      } } as never
      if (url === '/api/management/about/') return { status: 200, content: {
        about: { title: '关于本站', content: '<p>本站介绍</p>', update_time: '2026-10-08T00:00:00Z' },
      } } as never
      if (url === '/api/management/notifications/channels/') {
        return { status: 200, content: { channels: notificationChannels } } as never
      }
      if (url === '/api/management/notifications/telegram/') return { status: 200, content: {
        user_registration_enabled: true, guestbook_entry_enabled: false, course_review_enabled: true, reply_enabled: false,
      } } as never
      return { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } } as never
    })
  })

  const assertSection = (section: string, label: string) => {
    expect(findExactButton(label).getAttribute('aria-pressed')).toBe('true')
    expect(container.querySelectorAll('nav[aria-label="管理功能"] button[aria-pressed="true"]')).toHaveLength(1)
    if (section === 'uploads') expect(filter('审核状态')).not.toBeNull()
    if (section === 'announcements') expect(filter('公告状态')).not.toBeNull()
    if (section === 'files') expect(container.querySelector('[aria-label="资料维护工具"]')).not.toBeNull()
    if (section === 'notifications') expect(container.querySelectorAll('[role="switch"]')).toHaveLength(4)
    if (section === 'reports') expect(filter('举报状态')).not.toBeNull()
    if (section === 'about') expect(container.querySelector<HTMLTextAreaElement>('textarea[aria-label="公告正文"]')?.value).toBe('<p>本站介绍</p>')
  }

  it('loads the editor panel only when requested and retries a failed import in place', async () => {
    const fail = vi.fn(() => { throw new Error('panel unavailable') })
    vi.doMock('./AboutPanel.vue', fail)
    try {
      const router = await mountManage('/uploads')
      assertSection('uploads', '文件审核')
      expect(fail).not.toHaveBeenCalled()
      await router.push('/manage/about')
      await flush()
      expect(fail).toHaveBeenCalledOnce()
      expect(container.textContent).toContain('管理面板加载失败')
      expect(vi.mocked(api.get).mock.calls.some(([arg]) => arg.url === '/api/management/about/')).toBe(false)
    } finally {
      vi.doUnmock('./AboutPanel.vue')
    }
    findExactButton('重试').click()
    await flush()
    assertSection('about', '关于本站')
    expect(container.querySelector('[role="alert"]')).toBeNull()
  })

  it('ignores a late panel import after navigating back to the current review list', async () => {
    const moduleReady = deferred<void>()
    const setup = vi.fn(() => () => h('p', '过期面板'))
    const load = vi.fn(async () => {
      await moduleReady.promise
      return { default: { setup } }
    })
    vi.doMock('./NotificationPanel.vue', load)
    try {
      const router = await mountManage('/reports')
      await router.push('/manage/notifications')
      await nextTick()
      expect(container.querySelector('[aria-label="正在加载管理面板"]')).not.toBeNull()
      await router.push('/manage/reports')
      moduleReady.resolve()
      await vi.dynamicImportSettled()
      await flush()
      expect(load).toHaveBeenCalledOnce()
      expect(setup).not.toHaveBeenCalled()
      assertSection('reports', '举报处理')
    } finally {
      moduleReady.resolve()
      vi.doUnmock('./NotificationPanel.vue')
    }
  })

  it('keeps the announcement draft and its leave guard when the editor is hidden', async () => {
    const router = await mountManage('/announcements')
    router.addRoute({ path: '/other', component: { render: () => null } })
    const editor = () => container.querySelector<HTMLTextAreaElement>('textarea[aria-label="公告正文"]')
    editor()!.value = '保留草稿'
    editor()!.dispatchEvent(new Event('input', { bubbles: true }))
    await router.push('/manage/uploads')
    await flush()
    expect(editor()).toBeNull()
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(false)
    const leave = router.push('/other')
    await confirmAction('放弃公告草稿？', '继续编辑')
    await leave
    expect(router.currentRoute.value.path).toBe('/manage/uploads')
    await router.push('/manage/announcements')
    await flush()
    expect(editor()?.value).toBe('保留草稿')
  })

  it.each([
    ['uploads', '文件审核'], ['announcements', '公告管理'], ['files', '资料管理'],
    ['notifications', '通知设置'], ['reports', '举报处理'], ['about', '关于本站'],
  ])('opens the %s section from a direct link', async (section, label) => {
    const router = await mountManage(`/${section}`)
    expect(router.currentRoute.value.path).toBe(`/manage/${section}`)
    expect(router.currentRoute.value.params.section).toBe(section)
    expect(router.currentRoute.value.meta.isManagement).toBe(true)
    assertSection(section, label)
  })

  it('adds menu navigation to history and restores sections on back, forward and refresh', async () => {
    const router = await mountManage('/reports?next=%2Fadmin%2F&context=mail')
    findExactButton('公告管理').click()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe('/manage/announcements')
      assertSection('announcements', '公告管理')
    }, waitOptions)
    findExactButton('资料管理').click()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe('/manage/files')
      assertSection('files', '资料管理')
    }, waitOptions)
    expect(router.currentRoute.value.query).toEqual({ next: '/admin/', context: 'mail' })
    router.back()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe('/manage/announcements')
      assertSection('announcements', '公告管理')
    }, waitOptions)
    router.back()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe('/manage/reports')
      assertSection('reports', '举报处理')
    }, waitOptions)
    router.forward()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe('/manage/announcements')
      assertSection('announcements', '公告管理')
    }, waitOptions)
    expect(vi.mocked(api.get).mock.calls.filter(([request]) => request.url === '/api/management/session/')).toHaveLength(1)

    const location = router.currentRoute.value.fullPath.slice('/manage'.length)
    app!.unmount()
    app = undefined
    const refreshedRouter = await mountManage(location)
    expect(refreshedRouter.currentRoute.value.path).toBe('/manage/announcements')
    assertSection('announcements', '公告管理')
  })

  it.each([
    ['', 'uploads', '文件审核'],
    ['?tab=reports&next=%2Fadmin%2F&context=mail', 'reports', '举报处理'],
    ['/files?tab=reports&next=%2Fadmin%2F&context=mail', 'files', '资料管理'],
  ])('normalizes %s with replace, retains other queries and removes legacy tab', async (location, section, label) => {
    const router = await mountManage(location, '/notifications')
    await vi.waitFor(() => expect(router.currentRoute.value.path).toBe(`/manage/${section}`), waitOptions)
    expect(router.currentRoute.value.query.tab).toBeUndefined()
    if (location) expect(router.currentRoute.value.query).toEqual({ next: '/admin/', context: 'mail' })
    assertSection(section, label)
    findExactButton('关于本站').click()
    await vi.waitFor(() => expect(router.currentRoute.value.path).toBe('/manage/about'), waitOptions)
    router.back()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe(`/manage/${section}`)
      expect(router.currentRoute.value.query.tab).toBeUndefined()
      assertSection(section, label)
    }, waitOptions)
    router.back()
    await vi.waitFor(() => {
      expect(router.currentRoute.value.path).toBe('/manage/notifications')
      assertSection('notifications', '通知设置')
    }, waitOptions)
  })

  it('tests each channel independently without saving or resetting Telegram switches', async () => {
    const telegram = deferred<never>()
    vi.mocked(api.post).mockReturnValueOnce(telegram.promise).mockResolvedValueOnce({
      status: 502, errors: [{ err_msg: '邮件服务器连接失败。' }],
    } as never)
    await mountManage('/notifications')
    const button = (name: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="测试 ${name}"]`)!
    const toggle = container.querySelector<HTMLButtonElement>('[role="switch"]')!
    toggle.click()
    button('Telegram').click()
    button('Telegram').click()
    await flush()
    expect(button('Telegram').disabled).toBe(true)
    expect(button('邮箱').disabled).toBe(false)
    button('邮箱').click()
    await flush()
    expect(button('邮箱').disabled).toBe(false)
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('邮件服务器连接失败。')
    telegram.resolve({ status: 200, content: { channel: 'telegram' }, data: { message: '测试消息已发送。' } } as never)
    await flush()
    expect(button('Telegram').disabled).toBe(false)
    expect(container.querySelector('[role="status"]')?.textContent).toContain('测试消息已发送。')
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('邮件服务器连接失败。')
    expect(toggle.getAttribute('aria-checked')).toBe('false')
    expect(vi.mocked(api.post).mock.calls.map(([request]) => request)).toEqual([
      { url: '/api/management/notifications/test/', query: { channel: 'telegram' } },
      { url: '/api/management/notifications/test/', query: { channel: 'email' } },
    ])
  })

  it('supports new channels from the server, blocks unavailable ones and handles expired sessions', async () => {
    let elevated = true
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated } } as never
      if (url === '/api/management/notifications/channels/') return { status: 200, content: { channels: [
        { ...notificationChannels[1], unavailable: '调试模式下不发送邮件。' },
        { id: 'extra', label: '新渠道', target: '管理员', unavailable: null },
      ] } } as never
      return { status: 200, content: {} } as never
    })
    vi.mocked(api.post).mockResolvedValueOnce({ status: 429, retryAfter: 15 } as never)
      .mockResolvedValueOnce({ status: 403 } as never)
    await mountManage('/notifications')
    const mail = container.querySelector<HTMLButtonElement>('button[aria-label="测试 邮箱"]')!
    expect(mail.disabled).toBe(true)
    expect(container.textContent).toContain('调试模式下不发送邮件。')
    mail.click()
    const extra = container.querySelector<HTMLButtonElement>('button[aria-label="测试 新渠道"]')!
    extra.click()
    await flush()
    expect(api.post).toHaveBeenCalledExactlyOnceWith({ url: '/api/management/notifications/test/', query: { channel: 'extra' } })
    expect(container.querySelector('[role="alert"]')?.textContent).toContain('15 秒')
    elevated = false
    extra.click()
    await flush()
    expect(container.textContent).toContain('使用 Passkey 继续')
    expect(container.textContent).not.toContain('通知测试')
  })

  it.each(['/files?next=%2Fadmin%2F&context=mail', '?tab=files&next=%2Fadmin%2F&context=mail', '/notifications?next=%2Fadmin%2F&context=mail', '/monitoring?next=%2Fadmin%2F&context=mail'])('replaces unauthorized %s with the first permitted section', async location => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => (url === '/api/management/session/'
      ? { status: 200, content: { ...baseSession, elevated: true, permissions: {
        ...baseSession.permissions, review_resource_uploads: false, manage_resource_files: false, manage_telegram_notifications: false,
      } } } : { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } }) as never)
    const router = await mountManage(location)
    await vi.waitFor(() => expect(router.currentRoute.value.path).toBe('/manage/announcements'), waitOptions)
    expect(router.currentRoute.value.query).toEqual({ next: '/admin/', context: 'mail' })
    assertSection('announcements', '公告管理')
    expect(findExactButton('资料管理')).toBeUndefined()
    expect(findExactButton('通知设置')).toBeUndefined()
    expect(findExactButton('前端监控')).toBeUndefined()
    expect(vi.mocked(api.get).mock.calls.some(([request]) => request.url === '/api/management/monitoring/')).toBe(false)
    expect(vi.mocked(api.get).mock.calls.some(([request]) => request.url.startsWith('/api/management/notifications/'))).toBe(false)
    expect(fileManagerSetup).not.toHaveBeenCalled()
    expect(vi.mocked(api.get).mock.calls.some(([request]) => request.url.startsWith('/api/management/resources/'))).toBe(false)
  })

  it('defers section requests until Passkey verification and then loads the current route', async () => {
    let elevated = false
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated } } as never
      return { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } } as never
    })
    const router = await mountManage('/uploads?context=mail')
    await router.push('/manage/reports?context=mail')
    await flush()
    expect(container.textContent).toContain('使用 Passkey 继续')
    expect(vi.mocked(api.get).mock.calls.map(([request]) => request.url)).toEqual(['/api/management/session/'])
    vi.mocked(startAuthentication).mockResolvedValueOnce({ id: 'credential' } as never)
    vi.mocked(api.post).mockImplementation(async ({ url }) => {
      if (url === '/api/management/passkeys/authentication/verify/') elevated = true
      return { status: 200, content: {} } as never
    })
    findExactButton('验证 Passkey').click()
    await flush()
    expect(router.currentRoute.value.path).toBe('/manage/reports')
    assertSection('reports', '举报处理')
    expect(api.get).toHaveBeenCalledWith({
      options: { signal: expect.any(AbortSignal) },
      url: '/api/management/reports/', query: { status: 'pending', board: undefined, page: 1, pageSize: 10 },
    })
    expect(router.currentRoute.value.query).toEqual({ context: 'mail' })
  })
})

describe('resource blacklist navigation and permissions', () => {
  const tools = () => container.querySelector<HTMLElement>('[aria-label="资料维护工具"]')
  const blacklistTab = () => [...container.querySelectorAll<HTMLButtonElement>('nav[aria-label="资料维护"] button')]
    .find(button => button.textContent?.trim() === '投稿文件夹黑名单')
  const blacklistButton = (label: string) => container.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`)
  const blacklistRequests = () => vi.mocked(api.get).mock.calls.map(([request]) => request)
    .filter(request => request.url === '/api/management/uploads/blacklist/' || request.url === '/api/management/uploads/directories/')
  const fileRequests = () => vi.mocked(api.get).mock.calls.map(([request]) => request)
    .filter(request => request.url.startsWith('/api/management/resources/'))
  const mockResourceSession = (files: boolean, uploads: boolean) => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: {
        ...baseSession, elevated: true, permissions: {
          moderate_reports: false, publish_announcements: false, manage_telegram_notifications: false,
          manage_resource_files: files, review_resource_uploads: uploads,
        },
      } } as never
      if (url === '/api/management/uploads/blacklist/') return { status: 200, content: { paths: [] } } as never
      if (url === '/api/management/uploads/directories/') return { status: 200, content: {
        path: '/', updated_at: null, directories: [{ name: 'courses', path: '/courses' }],
      } } as never
      return { status: 200, content: { count: 0, results: [], page: 1, max_page: 1 } } as never
    })
  }

  it('offers the blacklist in resource tools and loads it only when selected', async () => {
    mockResourceSession(true, true)
    const router = await mountManage()
    expect(findExactButton('文件审核').getAttribute('aria-pressed')).toBe('true')
    expect(tools()).toBeNull()
    expect(container.textContent).not.toContain('投稿文件夹黑名单')
    expect(blacklistRequests()).toHaveLength(0)

    findExactButton('资料管理').click()
    await flush()
    expect(container.querySelector('[aria-label="资料文件管理"]')?.contains(tools())).toBe(true)
    expect(blacklistTab()!.getAttribute('aria-pressed')).toBe('false')
    expect(container.querySelectorAll('nav[aria-label="资料维护"] button[aria-pressed="true"]')).toHaveLength(0)
    expect(container.querySelector('[aria-label="禁止投稿的文件夹"]')).toBeNull()
    expect(blacklistRequests()).toHaveLength(0)

    blacklistTab()!.click()
    await flush()
    expect(router.currentRoute.value.query.tool).toBe('blacklist')
    expect(blacklistTab()!.getAttribute('aria-pressed')).toBe('true')
    expect(container.querySelector('[aria-label="禁止投稿的文件夹"]')).not.toBeNull()
    expect(blacklistRequests()).toEqual(expect.arrayContaining([
      { url: '/api/management/uploads/blacklist/' },
      { url: '/api/management/uploads/directories/', query: { path: '/' } },
    ]))
    expect(blacklistRequests()).toHaveLength(2)

    container.querySelector<HTMLButtonElement>('button[aria-label="关闭资料维护"]')!.click()
    await flush()
    expect(router.currentRoute.value.query.tool).toBeUndefined()
    expect(blacklistTab()!.getAttribute('aria-pressed')).toBe('false')
    expect(container.querySelector('[aria-label="禁止投稿的文件夹"]')).toBeNull()
    expect(blacklistRequests()).toHaveLength(2)
    findExactButton('文件审核').click()
    await flush()
    expect(tools()).toBeNull()
  })

  it('lets upload reviewers configure the blacklist without mounting file management', async () => {
    mockResourceSession(false, true)
    const router = await mountManage('/files')
    expect(router.currentRoute.value.path).toBe('/manage/files')
    expect(findExactButton('资料管理').getAttribute('aria-pressed')).toBe('true')
    expect([...container.querySelectorAll('nav[aria-label="资料维护"] button')].map(button => button.textContent?.trim())).toEqual(['投稿文件夹黑名单'])
    expect(findExactButton('添加目录说明')).toBeUndefined()
    expect(fileManagerSetup).not.toHaveBeenCalled()
    expect(container.querySelector('[aria-label="资料文件管理"]')).toBeNull()
    expect(fileRequests()).toHaveLength(0)
    expect(blacklistRequests()).toHaveLength(0)

    blacklistTab()!.click()
    await flush()
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: { paths: ['/courses'] } } as never)
    blacklistButton('拉黑 /courses')!.click()
    await flush()
    expect(api.post).toHaveBeenLastCalledWith({
      url: '/api/management/uploads/blacklist/', query: { path: '/courses', action: 'add' },
    })
    expect(blacklistButton('解除黑名单 /courses')).not.toBeNull()
    expect(blacklistButton('拉黑 /courses')).toBeNull()

    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: { paths: [] } } as never)
    blacklistButton('解除黑名单 /courses')!.click()
    await flush()
    expect(api.post).toHaveBeenLastCalledWith({
      url: '/api/management/uploads/blacklist/', query: { path: '/courses', action: 'remove' },
    })
    expect(blacklistButton('拉黑 /courses')).not.toBeNull()
    expect(fileManagerSetup).not.toHaveBeenCalled()
    expect(fileRequests()).toHaveLength(0)
  })

  it('keeps blacklist settings unavailable to file managers without upload review permission', async () => {
    mockResourceSession(true, false)
    await mountManage('/files?tool=blacklist')
    expect(findExactButton('资料管理').getAttribute('aria-pressed')).toBe('true')
    expect(findExactButton('文件审核')).toBeUndefined()
    expect(fileManagerSetup).toHaveBeenCalledOnce()
    expect(container.querySelector('[aria-label="资料文件管理"]')).not.toBeNull()
    expect(tools()).not.toBeNull()
    expect(blacklistTab()).toBeUndefined()
    expect(container.querySelector('[aria-label="禁止投稿的文件夹"]')).toBeNull()
    expect(container.textContent).not.toContain('投稿文件夹黑名单')
    expect(blacklistRequests()).toHaveLength(0)
    expect(api.post).not.toHaveBeenCalled()
  })

  it.each([false, true])('reloads the session when blacklist authorization expires with file management %s', async files => {
    mockResourceSession(files, true)
    await mountManage('/files')
    blacklistTab()!.click()
    await flush()
    const initialSessionRequests = vi.mocked(api.get).mock.calls.filter(([request]) => request.url === '/api/management/session/')
    expect(initialSessionRequests).toHaveLength(1)
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url !== '/api/management/session/') throw new Error(`Unexpected request after expiration: ${url}`)
      return { status: 200, content: baseSession } as never
    })
    vi.mocked(api.post).mockResolvedValueOnce({
      status: 403, errors: [{ err_msg: '请重新验证管理权限' }],
    } as never)
    blacklistButton('拉黑 /courses')!.click()
    await flush()
    expect(vi.mocked(api.get).mock.calls.filter(([request]) => request.url === '/api/management/session/')).toHaveLength(2)
    expect(container.textContent).toContain('使用 Passkey 继续')
    expect(findExactButton('验证 Passkey')).toBeDefined()
    expect(tools()).toBeNull()
    expect(container.querySelector('[aria-label="资料文件管理"]')).toBeNull()
  })
})

describe('management Passkey flow', () => {
  it('shows a disabled fallback when WebAuthn is unsupported', async () => {
    vi.mocked(browserSupportsWebAuthn).mockReturnValue(false)
    await mountManage()

    const button = findButton('当前浏览器不支持 Passkey')
    expect(button.disabled).toBe(true)
    expect(startAuthentication).not.toHaveBeenCalled()
  })

  it.each([
    ['取消', new Error('用户取消了 Passkey 验证')],
    ['超时', new Error('Passkey 验证超时')],
  ])('surfaces browser %s without sending a verify request', async (_label, browserError) => {
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: {} } as never)
    vi.mocked(startAuthentication).mockRejectedValueOnce(browserError)
    await mountManage()

    findButton('验证 Passkey').click()
    await flush()

    expect(container.textContent).toContain(browserError.message)
    expect(api.post).toHaveBeenCalledTimes(1)
  })

  it('shows server verification failures and does not enter the panel', async () => {
    vi.mocked(api.post)
      .mockResolvedValueOnce({ status: 200, content: {} } as never)
      .mockResolvedValueOnce({
        status: 400,
        errors: [{ field: 'passkey', err_code: 'passkey_verification_failed', err_msg: 'Passkey 验证失败，请重试' }],
      } as never)
    vi.mocked(startAuthentication).mockResolvedValueOnce({ id: 'credential' } as never)
    await mountManage('?next=https://evil.example/')

    findButton('验证 Passkey').click()
    await flush()

    expect(container.textContent).toContain('Passkey 验证失败，请重试')
    expect([...container.querySelectorAll('h1')].some(heading => heading.textContent === '管理员面板')).toBe(false)
  })

  it('supports first enrollment and reports browser registration cancellation', async () => {
    vi.mocked(api.get).mockResolvedValue({
      status: 200,
      content: { ...baseSession, passkey_enrolled: false, passkey_count: 0 },
    } as never)
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: {} } as never)
    vi.mocked(startRegistration).mockRejectedValueOnce(new Error('已取消创建 Passkey'))
    await mountManage()

    const inputs = container.querySelectorAll('input')
    ;(inputs[0] as HTMLInputElement).value = 'Security key'
    inputs[0].dispatchEvent(new Event('input'))
    ;(inputs[1] as HTMLInputElement).value = 'one-time-code'
    inputs[1].dispatchEvent(new Event('input'))
    await nextTick()
    findButton('绑定 Passkey').click()
    await flush()

    expect(container.textContent).toContain('已取消创建 Passkey')
    expect(api.post).toHaveBeenCalledTimes(1)
  })

  it('surfaces an actionable KeePassXC localhost error even when followed by an empty response', async () => {
    vi.mocked(api.get).mockResolvedValue({
      status: 200,
      content: { ...baseSession, passkey_enrolled: false, passkey_count: 0 },
    } as never)
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: {} } as never)
    vi.mocked(startRegistration).mockImplementationOnce(async () => {
      document.dispatchEvent(new CustomEvent('kpxc-passkeys-response', {
        detail: { errorCode: '25', errorMessage: '提供的 URL 无效' },
      }))
      document.dispatchEvent(new CustomEvent('kpxc-passkeys-response', {
        detail: { fallback: false },
      }))
      throw new Error('Registration was not completed')
    })
    await mountManage()

    const inputs = container.querySelectorAll('input')
    ;(inputs[0] as HTMLInputElement).value = 'KeePassXC'
    inputs[0].dispatchEvent(new Event('input'))
    ;(inputs[1] as HTMLInputElement).value = 'one-time-code'
    inputs[1].dispatchEvent(new Event('input'))
    await nextTick()
    findButton('绑定 Passkey').click()
    await flush()

    expect(container.textContent).toContain('KeePassXC-Browser 错误码 25')
    expect(container.textContent).toContain('提供的 URL 无效')
    expect(container.textContent).toContain('允许将 localhost 用于 Passkey')
    expect(api.post).toHaveBeenCalledTimes(1)
  })

  it('explains a KeePassXC empty response without claiming an error code exists', async () => {
    vi.mocked(api.get).mockResolvedValue({
      status: 200,
      content: { ...baseSession, passkey_enrolled: false, passkey_count: 0 },
    } as never)
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: {} } as never)
    vi.mocked(startRegistration).mockImplementationOnce(async () => {
      document.dispatchEvent(new CustomEvent('kpxc-passkeys-response', {
        detail: { fallback: false },
      }))
      throw new Error('Registration was not completed')
    })
    await mountManage()

    const inputs = container.querySelectorAll('input')
    ;(inputs[0] as HTMLInputElement).value = 'KeePassXC'
    inputs[0].dispatchEvent(new Event('input'))
    ;(inputs[1] as HTMLInputElement).value = 'one-time-code'
    inputs[1].dispatchEvent(new Event('input'))
    await nextTick()
    findButton('绑定 Passkey').click()
    await flush()

    expect(container.textContent).toContain('扩展返回了空响应')
    expect(container.textContent).not.toContain('KeePassXC-Browser 错误码')
    expect(api.post).toHaveBeenCalledTimes(1)
  })

  it('offers another enrollment after an administrator is elevated', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => (url === '/api/management/session/'
      ? { status: 200, content: { ...baseSession, elevated: true } }
      : { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } }) as never)
    await mountManage()

    findButton('添加备用 Passkey').click()
    await nextTick()

    expect(container.textContent).toContain('添加管理员 Passkey')
    expect(container.querySelectorAll('input')).toHaveLength(2)
  })

  it('shows a toast after accepting a resource approval', async () => {
    const upload = {
      id: 42,
      revision: 1,
      status: 'pending',
      target_path: '/courses',
      total_size_display: '1 KB',
      uploaded_by: { nickname: '投稿人', username: 'student' },
      files: [],
      publish_error: '',
    }
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') {
        return { status: 200, content: { ...baseSession, elevated: true } } as never
      }
      if (url === '/api/management/reports/') {
        return { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } } as never
      }
      return { status: 200, content: { results: [upload], page: 1, max_page: 1, count: 1 } } as never
    })
    vi.mocked(api.post).mockResolvedValue({ status: 200, content: { upload_request: upload } } as never)
    await mountManage()

    findButton('文件审核').click()
    await flush()
    findButton('通过并发布').click()
    await flush()

    expect(messageSuccess).toHaveBeenCalledWith('审核已通过，资料正在发布。')
  })

  it('loads and saves four independent Telegram notification switches', async () => {
    const settings = {
      user_registration_enabled: true,
      guestbook_entry_enabled: true,
      course_review_enabled: false,
      reply_enabled: true,
    }
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') {
        return { status: 200, content: { ...baseSession, elevated: true } } as never
      }
      if (url === '/api/management/notifications/telegram/') {
        return { status: 200, content: settings } as never
      }
      if (url === '/api/management/notifications/channels/') {
        return { status: 200, content: { channels: notificationChannels } } as never
      }
      return { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } } as never
    })
    vi.mocked(api.post).mockResolvedValue({
      status: 200,
      content: { ...settings, user_registration_enabled: false },
    } as never)
    await mountManage()

    findButton('通知设置').click()
    await flush()
    const switches = container.querySelectorAll<HTMLButtonElement>('[role="switch"]')
    expect(switches).toHaveLength(4)
    expect([...switches].map(item => item.getAttribute('aria-label'))).toEqual(['用户注册', '发表留言', '发表课程评价', '发表回复'])
    expect([...switches].map(item => item.getAttribute('aria-checked'))).toEqual(['true', 'true', 'false', 'true'])
    switches[0].click()
    await flush()
    expect([...switches].map(item => item.getAttribute('aria-checked'))).toEqual(['false', 'true', 'false', 'true'])
    findButton('保存设置').click()
    await flush()

    expect(api.post).toHaveBeenCalledWith({
      url: '/api/management/notifications/telegram/',
      query: { ...settings, user_registration_enabled: false },
    })
    expect(container.textContent).toContain('设置已保存。')
  })

  it('links approved uploads to a decoded main-site directory while retaining encoded hrefs', async () => {
    const encodedResourceUrl = 'https://nwu.icu/disk/%E3%80%901%E3%80%91%E4%B8%AD%E5%9B%BD%E7%89%B9%E8%89%B2%E8%AF%BE%E7%A8%8B%28%E6%AF%9B%E6%A6%82%E9%A9%AC%E5%8E%9F%29/%E9%A9%AC%E5%8E%9F'
    const uploads = [
      {
        id: 43,
        revision: 1,
        status: 'approved',
        target_path: '/【1】中国特色课程(毛概马原)/马原',
        total_size_display: '1 KB',
        uploaded_by: { nickname: '投稿人', username: 'student' },
        files: [{ id: 101, relative_path: '讲义.pdf', size_display: '1 KB' }],
        publish_error: '',
        resource_url: encodedResourceUrl,
      },
      {
        id: 44,
        revision: 1,
        status: 'pending',
        target_path: '/待审核',
        total_size_display: '2 KB',
        uploaded_by: { nickname: '投稿人', username: 'student' },
        files: [{ id: 102, relative_path: '待审核.pdf', size_display: '2 KB' }],
        publish_error: '',
        resource_url: null,
      },
    ]
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') {
        return { status: 200, content: { ...baseSession, elevated: true } } as never
      }
      if (url === '/api/management/reports/') {
        return { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } } as never
      }
      return { status: 200, content: { results: uploads, page: 1, max_page: 1, count: 2 } } as never
    })
    await mountManage()

    findButton('文件审核').click()
    await flush()

    const resourceLink = container.querySelector(`a[href="${encodedResourceUrl}"]`) as HTMLAnchorElement
    expect(resourceLink.textContent).toBe('https://nwu.icu/disk/【1】中国特色课程(毛概马原)/马原')
    expect(resourceLink.target).toBe('_blank')
    expect(resourceLink.rel).toBe('noopener noreferrer')
    expect(container.querySelector('a[href="/api/management/uploads/files/101/download/"]')).toBeNull()
    expect(container.textContent).toContain('讲义.pdf · 1 KB')
    expect(container.querySelector('a[href="/api/management/uploads/files/102/download/"]')).not.toBeNull()
  })

  it('retains an unsaved about draft across tabs and after another editor saves first', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      if (url === '/api/management/about/') return { status: 200, content: { about: { content: '原文', update_time: null } } } as never
      return { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } } as never
    })
    vi.mocked(api.put).mockResolvedValueOnce({ status: 409, errors: [{ err_msg: '已有更新' }] } as never)
    await mountManage('?tab=about')
    const editor = () => container.querySelector<HTMLTextAreaElement>('textarea[aria-label="公告正文"]')!
    editor().value = '本地草稿'
    editor().dispatchEvent(new Event('input', { bubbles: true }))
    findExactButton('公告管理').click()
    await flush()
    findExactButton('关于本站').click()
    await flush()
    expect(editor().value).toBe('本地草稿')
    findExactButton('保存内容').click()
    await flush()
    expect(editor().value).toBe('本地草稿')
    expect(findExactButton('保存内容').disabled).toBe(true)
    const stale = deferred<never>()
    vi.mocked(api.get).mockReturnValueOnce(stale.promise)
    findExactButton('放弃草稿并载入最新版').click()
    await flush()
    findExactButton('公告管理').click()
    await flush()
    stale.resolve({ status: 200, content: { about: { content: '过期响应', update_time: null } } } as never)
    findExactButton('关于本站').click()
    await flush()
    expect(editor().value).toBe('本地草稿')
    expect(findExactButton('放弃草稿并载入最新版').disabled).toBe(false)
    findExactButton('放弃草稿并载入最新版').click()
    await flush()
    expect(editor().value).toBe('原文')
  })

  it('loads and saves the about page with the announcement rich text editor', async () => {
    let content = '<p>原介绍</p>'
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      if (url === '/api/management/about/') return { status: 200, content: { about: { title: '关于本站', content, update_time: '2026-09-23T00:00:00Z' } } } as never
      return { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } } as never
    })
    vi.mocked(api.put).mockImplementation(async ({ query }: any) => {
      content = query.content
      return { status: 200, content: { about: { title: '关于本站', content, update_time: '2026-09-23T00:00:00Z' } } } as never
    })
    await mountManage('?tab=about')

    expect(findExactButton('关于本站')).not.toBeUndefined()
    const editor = container.querySelector('textarea[aria-label="公告正文"]') as HTMLTextAreaElement
    expect(editor.value).toBe('<p>原介绍</p>')
    editor.value = '<p>新介绍</p><a href="/announcements">公告</a>'
    editor.dispatchEvent(new Event('input', { bubbles: true }))
    findExactButton('保存内容').click()
    await flush()

    expect(api.put).toHaveBeenCalledWith({
      url: '/api/management/about/',
      query: { content: '<p>新介绍</p><a href="/announcements">公告</a>', expected_update_time: '2026-09-23T00:00:00Z' },
    })
    expect(container.textContent).toContain('内容已保存。')
    expect(editor.value).toBe(content)
  })

  it('keeps the about editor unavailable when its content cannot be loaded', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return { status: 500, errors: [] } as never
    })
    await mountManage('?tab=about')

    expect(container.textContent).toContain('关于本站加载失败。')
    expect(findExactButton('保存内容').disabled).toBe(true)
    expect(api.put).not.toHaveBeenCalled()
  })

  it('publishes announcements with the default priority and reloads the published list', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return { status: 200, content: { results: [], page: 1, max_page: 1, count: 0 } } as never
    })
    vi.mocked(api.post).mockResolvedValue({ status: 201, content: { entry: announcementEntry, created: true } } as never)
    await mountManage('?tab=announcements')

    const title = container.querySelector('input[maxlength="100"]') as HTMLInputElement
    title.value = '新公告'
    title.dispatchEvent(new Event('input', { bubbles: true }))
    const content = container.querySelector('textarea[aria-label="公告正文"]') as HTMLTextAreaElement
    content.value = '<p>新正文</p>'
    content.dispatchEvent(new Event('input', { bubbles: true }))
    findButton('发布公告').click()
    await flush()

    expect(api.post).toHaveBeenCalledWith({
      url: '/api/management/announcements/',
      query: {
        title: '新公告', content: '<p>新正文</p>', priority: 0, submission_id: expect.any(String),
      },
    })
    expect(container.textContent).toContain('公告已发布。')
    expect(title.value).toBe('')
    title.value = '下一条公告'
    title.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
    expect(container.textContent).not.toContain('公告已发布。')
    expect(api.post).toHaveBeenCalledTimes(1)
  })

  const editField = async (input: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    input.value = value
    input.dispatchEvent(new Event('input', { bubbles: true }))
    await flush()
  }
  const startAnnouncementEdit = async (entries: (id?: number) => typeof announcementEntry[]) => {
    vi.mocked(api.get).mockImplementation(async ({ url, query }: { url: string; query?: { id?: number } }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      const results = url === '/api/management/announcements/' ? entries(query?.id) : []
      return { status: 200, content: { results, page: 1, max_page: 1, count: results.length } } as never
    })
    await mountManage('?tab=announcements')
    findExactButton('编辑').click()
    await flush()
    return {
      title: container.querySelector<HTMLInputElement>('input[maxlength="100"]')!,
      body: container.querySelector<HTMLTextAreaElement>('textarea[aria-label="公告正文"]')!,
      priority: container.querySelector<HTMLInputElement>('input[type="number"]')!,
    }
  }

  it('compares the latest announcement without losing a draft priority and merges against that version explicitly', async () => {
    let entry = announcementEntry
    const { body, priority } = await startAnnouncementEdit(() => [entry])
    await editField(priority, '90')
    entry = { ...announcementEntry, content: '<p>周五答疑</p>', updated_at: '2026-09-23T00:00:00Z' }
    vi.mocked(api.put).mockResolvedValueOnce({ status: 409, errors: [] } as never)
    findExactButton('保存修改').click()
    await flush()
    expect(api.put).toHaveBeenCalledWith(expect.objectContaining({
      query: expect.objectContaining({ expected_updated_at: announcementEntry.updated_at }),
    }))
    const comparison = container.querySelector('[aria-label="公告版本对照"]')!
    expect(comparison.textContent).toContain('公告已被其他管理员修改')
    expect(comparison.textContent).toContain('优先级 20')
    expect(comparison.textContent).toContain('周五答疑')
    expect(comparison.querySelector('input,textarea,[contenteditable]')).toBeNull()
    expect(findExactButton('保存修改').disabled).toBe(true)
    findExactButton('保存修改').click()
    findExactButton('编辑').click()
    expect(priority.value).toBe('90')
    expect(body.value).toBe(announcementEntry.content)
    findExactButton('合并到草稿').click()
    await flush()
    expect(priority.value).toBe('90')
    expect(body.value).toBe(entry.content)
    expect(api.put).toHaveBeenCalledTimes(1)
    vi.mocked(api.put).mockResolvedValueOnce({ status: 200, content: { entry } } as never)
    findExactButton('保存修改').click()
    await flush()
    expect(api.put).toHaveBeenLastCalledWith({
      url: '/api/management/announcements/:id/', params: { id: entry.id },
      query: { title: entry.title, content: entry.content, priority: 90, expected_updated_at: entry.updated_at },
    })
    expect(container.textContent).toContain('公告已更新。')
  })

  it('retries a missing conflict by id after a visibility change and confirms replacing overlapping edits', async () => {
    const latest = { ...announcementEntry, content: '<p>新版</p>', updated_at: '2026-09-24T00:00:00Z', is_visible: false }
    let moved = false
    let lookupFailed = true
    const { body, priority } = await startAnnouncementEdit(id => {
      if (!moved) return [announcementEntry]
      if (id !== announcementEntry.id) return []
      if (lookupFailed) throw new Error('获取失败')
      return [latest]
    })
    await editField(body, '<p>本地稿</p>')
    await editField(priority, '90')
    moved = true
    vi.mocked(api.put).mockResolvedValueOnce({ status: 409, errors: [] } as never)
    findExactButton('保存修改').click()
    await flush()
    expect(findExactButton('保存修改').disabled).toBe(true)
    expect(container.textContent).toContain('暂时无法读取最新版')
    lookupFailed = false
    findExactButton('重新核对').click()
    await flush()
    expect(api.get).toHaveBeenCalledWith({ url: '/api/management/announcements/', query: { id: announcementEntry.id } })
    expect(container.textContent).toContain('已隐藏')
    expect(container.textContent).toContain('双方都修改了正文')
    findExactButton('载入最新版').click()
    await confirmAction('放弃公告草稿？', '继续编辑')
    expect(body.value).toBe('<p>本地稿</p>')
    expect(priority.value).toBe('90')
    findExactButton('载入最新版').click()
    await confirmAction('放弃公告草稿？', '放弃修改')
    expect(body.value).toBe(latest.content)
    expect(priority.value).toBe('20')
    expect(container.querySelector('[aria-label="公告版本对照"]')).toBeNull()
    expect(api.put).toHaveBeenCalledTimes(1)
  })

  it('protects unsaved announcements against reselecting, switching, changing visibility, deleting and cancelling', async () => {
    const second = { ...announcementEntry, id: 92, title: '另一条' }
    const { body, title } = await startAnnouncementEdit(() => [announcementEntry, second])
    await editField(body, '<p>未保存正文</p>')
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(false)
    expect(findExactButton('编辑').disabled).toBe(true)
    expect(findExactButton('隐藏').disabled).toBe(true)
    findExactButton('编辑').click()
    findExactButton('隐藏').click()
    findExactButton('取消编辑').click()
    await confirmAction('放弃公告草稿？', '继续编辑')
    expect(body.value).toBe('<p>未保存正文</p>')
    const switchEdit = () => container.querySelectorAll('article')[1]!.querySelector('button')!.click()
    switchEdit()
    await confirmAction('放弃公告草稿？', '继续编辑')
    expect(body.value).toBe('<p>未保存正文</p>')
    switchEdit()
    await confirmAction('放弃公告草稿？', '放弃修改')
    expect(title.value).toBe(second.title)
    expect(window.dispatchEvent(new Event('beforeunload', { cancelable: true }))).toBe(true)
    expect(api.post).not.toHaveBeenCalled()
  })

  it('blocks publishing or deleting a hidden announcement while it has unsaved changes', async () => {
    const { priority } = await startAnnouncementEdit(() => [{ ...announcementEntry, is_visible: false }])
    await editField(priority, '65')
    expect(findExactButton('发布').disabled).toBe(true)
    expect(findExactButton('删除').disabled).toBe(true)
    await editField(priority, '20')
    expect(findExactButton('发布').disabled).toBe(false)
    expect(findExactButton('删除').disabled).toBe(false)
  })

  it('prefills an announcement and saves title, content, and bounded priority through PUT', async () => {
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return { status: 200, content: { results: [announcementEntry], page: 1, max_page: 1, count: 1 } } as never
    })
    vi.mocked(api.put).mockResolvedValue({
      status: 200,
      content: { entry: { ...announcementEntry, title: '更新公告', priority: 100, updated_at: '2026-09-22T00:00:00Z' } },
    } as never)
    await mountManage('?tab=announcements')

    findButton('编辑').click()
    await nextTick()
    const title = container.querySelector('input[maxlength="100"]') as HTMLInputElement
    const priority = container.querySelector('input[type="number"]') as HTMLInputElement
    expect(title.value).toBe('原公告')
    expect(priority.value).toBe('20')
    title.value = '更新公告'
    title.dispatchEvent(new Event('input', { bubbles: true }))
    priority.value = '100'
    priority.dispatchEvent(new Event('input', { bubbles: true }))
    findButton('保存修改').click()
    await flush()

    expect(api.put).toHaveBeenCalledWith({
      url: '/api/management/announcements/:id/',
      params: { id: 91 },
      query: { title: '更新公告', content: '<p>原正文</p>', priority: 100, expected_updated_at: announcementEntry.updated_at },
    })
    expect(container.textContent).toContain('公告已更新。')
  })

  it('freezes editor switching while an announcement update is in flight', async () => {
    const update = deferred<any>()
    vi.mocked(api.get).mockImplementation(async ({ url }) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return { status: 200, content: { results: [announcementEntry], page: 1, max_page: 1, count: 1 } } as never
    })
    vi.mocked(api.put).mockReturnValue(update.promise as never)
    await mountManage('?tab=announcements')

    findExactButton('编辑').click()
    await nextTick()
    findExactButton('保存修改').click()
    await nextTick()

    expect(findExactButton('取消编辑').disabled).toBe(true)
    expect(findExactButton('编辑').disabled).toBe(true)
    expect(findExactButton('隐藏').disabled).toBe(true)

    update.resolve({ status: 200, content: { entry: { ...announcementEntry, updated_at: '2026-09-22T00:00:00Z' } } })
    await flush()
    expect(container.textContent).toContain('公告已更新。')
  })

  it('ignores an older announcement response after the visibility filter changes', async () => {
    const publishedRequest = deferred<any>()
    const hiddenRequest = deferred<any>()
    const hidden = { ...announcementEntry, id: 92, title: '隐藏的新公告', is_visible: false }
    vi.mocked(api.get).mockImplementation(({ url, query }: any) => {
      if (url === '/api/management/session/') {
        return Promise.resolve({ status: 200, content: { ...baseSession, elevated: true } }) as never
      }
      return (query?.visibility === 'hidden' ? hiddenRequest.promise : publishedRequest.promise) as never
    })
    await mountManage('?tab=announcements')

    await selectFilter('公告状态', '已隐藏')
    hiddenRequest.resolve({ status: 200, content: { results: [hidden], page: 1, max_page: 1, count: 1 } })
    await flush()
    expect(container.textContent).toContain('隐藏的新公告')

    publishedRequest.resolve({ status: 200, content: { results: [announcementEntry], page: 1, max_page: 1, count: 1 } })
    await flush()
    expect(container.textContent).toContain('隐藏的新公告')
    expect(container.textContent).not.toContain('原公告')
  })

  it('does not act on an independently refreshed list while an older body is open', async () => {
    let entries = [announcementEntry]
    const { body } = await startAnnouncementEdit(() => entries)
    entries = []
    await selectFilter('公告状态', '已隐藏')
    entries = [{ ...announcementEntry, content: '<p>返校安排</p>', updated_at: '2026-09-25T00:00:00Z' }]
    await selectFilter('公告状态', '已发布')
    findExactButton('隐藏').click()
    await flush()
    expect(api.post).not.toHaveBeenCalled()
    expect(container.textContent).toContain('编辑区与列表中的公告版本不同')
    expect(body.value).toBe(announcementEntry.content)
    findExactButton('编辑').click()
    await flush()
    expect(body.value).toBe(entries[0].content)
  })

  it.each(['发布', '隐藏'])('requires a fresh decision before attempting %s on a changed announcement', async label => {
    let entry = { ...announcementEntry, is_visible: label === '隐藏' }
    const { body } = await startAnnouncementEdit(() => [entry])
    entry = { ...entry, content: '<p>最新安排</p>', updated_at: '2026-09-22T00:00:00Z' }
    vi.mocked(api.post).mockResolvedValueOnce({ status: 409 } as never)
    findExactButton(label).click()
    await flush()
    expect(api.post).toHaveBeenCalledTimes(1)
    expect(api.post).toHaveBeenCalledWith(expect.objectContaining({
      query: { visible: !entry.is_visible, expected_updated_at: announcementEntry.updated_at },
    }))
    expect(container.textContent).toContain(`本次未${label}`)
    expect(container.querySelector('article')?.textContent).toContain('最新安排')
    expect(body.value).toBe(entry.content)
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content: { entry: { ...entry, is_visible: !entry.is_visible } } } as never)
    findExactButton(label).click()
    await flush()
    expect(api.post).toHaveBeenLastCalledWith(expect.objectContaining({
      query: { visible: !entry.is_visible, expected_updated_at: entry.updated_at },
    }))
    expect(container.textContent).not.toContain(`本次未${label}`)
  })

  it('keeps another draft during a stale deletion and requires confirmation against the new version', async () => {
    let hidden = { ...announcementEntry, id: 92, is_visible: false }
    const { body } = await startAnnouncementEdit(() => [announcementEntry, hidden])
    await editField(body, '<p>还在编辑</p>')
    findExactButton('删除').click()
    hidden = { ...hidden, content: '<p>刚修改的隐藏稿</p>', updated_at: '2026-09-23T00:00:00Z' }
    vi.mocked(api.delete).mockResolvedValueOnce({ status: 409 } as never)
    await confirmAction('删除公告', '删除公告')
    expect(api.delete).toHaveBeenCalledTimes(1)
    expect(api.delete).toHaveBeenCalledWith(expect.objectContaining({
      params: { id: hidden.id }, query: { expected_updated_at: announcementEntry.updated_at },
    }))
    expect(container.textContent).toContain('本次未删除')
    expect(container.textContent).toContain('刚修改的隐藏稿')
    expect(body.value).toBe('<p>还在编辑</p>')
    findExactButton('删除').click()
    await confirmAction('删除公告', '取消')
    expect(api.delete).toHaveBeenCalledTimes(1)
    vi.mocked(api.delete).mockResolvedValueOnce({ status: 200, content: { entry_id: hidden.id } } as never)
    findExactButton('删除').click()
    await confirmAction('删除公告', '删除公告')
    expect(api.delete).toHaveBeenLastCalledWith(expect.objectContaining({
      params: { id: hidden.id }, query: { expected_updated_at: hidden.updated_at },
    }))
    expect(body.value).toBe('<p>还在编辑</p>')
  })

  it('toggles visibility and only offers deletion for hidden announcements', async () => {
    const hidden = { ...announcementEntry, is_visible: false, updated_at: '2026-09-22T00:00:00Z' }
    vi.mocked(api.get).mockImplementation(async ({ url, query }: any) => {
      if (url === '/api/management/session/') return { status: 200, content: { ...baseSession, elevated: true } } as never
      return {
        status: 200,
        content: { results: query?.visibility === 'hidden' ? [hidden] : [announcementEntry], page: 1, max_page: 1, count: 1 },
      } as never
    })
    vi.mocked(api.post).mockImplementation(async ({ query }: any) => ({
      status: 200,
      content: { entry: { ...announcementEntry, is_visible: query.visible } },
    }) as never)
    vi.mocked(api.delete).mockResolvedValue({ status: 200, content: { entry_id: hidden.id } } as never)
    await mountManage('?tab=announcements')

    expect(findButton('删除')).toBeUndefined()
    findButton('隐藏').click()
    await flush()
    expect(api.post).toHaveBeenCalledWith({
      url: '/api/management/announcements/:id/visibility/', params: { id: 91 },
      query: { visible: false, expected_updated_at: announcementEntry.updated_at },
    })

    await selectFilter('公告状态', '已隐藏')
    expect(findExactButton('发布')).not.toBeUndefined()
    findExactButton('发布').click()
    await flush()
    expect(api.post).toHaveBeenCalledWith({
      url: '/api/management/announcements/:id/visibility/', params: { id: 91 },
      query: { visible: true, expected_updated_at: hidden.updated_at },
    })
    findButton('删除').click()
    await flush()
    expect(confirmation('删除公告')?.textContent).toContain('确定从公告管理中移除这条已隐藏的公告吗？移除后无法在管理界面恢复。')
    expect(api.delete).not.toHaveBeenCalled()
    await confirmAction('删除公告', '取消')
    expect(api.delete).not.toHaveBeenCalled()
    expect(container.textContent).toContain('原公告')
    findButton('删除').click()
    await confirmAction('删除公告', '删除公告')
    expect(api.delete).toHaveBeenCalledWith({
      url: '/api/management/announcements/:id/', params: { id: 91 }, query: { expected_updated_at: hidden.updated_at },
    })
  })
})
