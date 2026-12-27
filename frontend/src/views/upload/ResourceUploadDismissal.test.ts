import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { createApp, h, type App } from 'vue'
import { createMemoryHistory, createRouter, RouterView } from 'vue-router'
import ShadcnFeedbackProvider from '@/components/common/ShadcnFeedbackProvider.vue'
import { api } from '@/lib/requests'
import ResourceUpload from './ResourceUpload.vue'

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), put: vi.fn() } }))
vi.mock('@/lib/captchaChallenge', () => ({ requestCaptchaProof: vi.fn() }))
vi.mock('@/components/tinyComponents/Time.vue', () => ({ default: { render: () => h('time') } }))

let app: App
let host: HTMLDivElement
const settle = () => vi.advanceTimersByTimeAsync(30)
const button = (text: string) => [...document.querySelectorAll('button')].find(node => node.textContent?.trim() === text)!
const close = () => document.querySelector<HTMLButtonElement>('[aria-label="关闭编辑窗口"]')!.click()
const tryUnload = () => window.dispatchEvent(new Event('beforeunload', { cancelable: true }))

beforeEach(() => {
  vi.useFakeTimers()
  vi.clearAllMocks()
  host = document.createElement('div')
  document.body.append(host)
})
afterEach(() => {
  app.unmount()
  host.remove()
  vi.clearAllTimers()
  vi.useRealTimers()
})

const openEditor = async (status = 'pending') => {
  const record = {
    id: 1, can_edit: true, status, target_path: '/课程资料', creates_new_folder: false, total_size: 7,
    files: [{ id: 10, original_name: '资料.pdf', relative_path: '资料.pdf', size: 7 }],
  }
  vi.mocked(api.get).mockImplementation(async ({ url }) => {
    if (url === '/api/upload/request/') return { status: 200, content: { upload_requests: [record] } } as never
    if (url === '/api/upload/directories/') return { status: 200, content: { path: record.target_path, directories: [] } } as never
    return { status: 200, content: {
      max_file_count: 20, max_file_size: 1024, allowed_extensions: ['.pdf'], quota: { limit: 1024, used: 7, remaining: 1017 },
    } } as never
  })
  const router = createRouter({ history: createMemoryHistory(), routes: [
    { path: '/upload', component: ResourceUpload },
    { path: '/', component: { render: () => h('div') } },
  ] })
  await router.push('/upload')
  app = createApp({ render: () => h(ShadcnFeedbackProvider, null, { default: () => h(RouterView) }) }).use(router)
  app.mount(host)
  await settle()
  button('编辑投稿').click()
  await vi.dynamicImportSettled()
  await settle()
  return router
}

describe('upload editor dismissal with real dialogs', () => {
  it.each(['pending', 'rejected'])('closes an unchanged %s submission without a prompt', async status => {
    await openEditor(status)
    expect(button('保存修改').disabled).toBe(status === 'pending')
    document.querySelector<HTMLButtonElement>('[aria-label="删除 资料.pdf"]')!.click()
    await settle()
    document.querySelector<HTMLButtonElement>('[aria-label="撤销删除 资料.pdf"]')!.click()
    await settle()
    expect(tryUnload()).toBe(true)
    close()
    await settle()
    expect(document.querySelector('[role="dialog"]')).toBeNull()
  })

  it('keeps files and deletion flags until explicitly discarded via close, cancel, overlay or Escape', async () => {
    await openEditor()
    document.querySelector<HTMLButtonElement>('[aria-label="删除 资料.pdf"]')!.click()
    const input = document.querySelector<HTMLInputElement>('[role="dialog"] input[type="file"]')!
    Object.defineProperty(input, 'files', { value: [new File(['revision'], '修订稿.pdf')] })
    input.dispatchEvent(new Event('change', { bubbles: true }))
    await settle()
    expect(button('保存修改').disabled).toBe(false)
    for (const dismiss of [
      close,
      () => button('取消').click(),
      () => document.querySelector<HTMLElement>('[data-shadcn-modal-overlay]')!.click(),
      () => document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true })),
    ]) {
      dismiss()
      await settle()
      expect(document.querySelectorAll('[aria-label="放弃投稿修改？"]')).toHaveLength(1)
      button('继续编辑').click()
      await settle()
      expect(document.querySelector('[aria-label="撤销删除 资料.pdf"]')).not.toBeNull()
      expect(document.querySelector('p[title="修订稿.pdf"]')).not.toBeNull()
    }
    close()
    await settle()
    button('放弃修改').click()
    await settle()
    expect(document.querySelector('[role="dialog"]')).toBeNull()
    expect(tryUnload()).toBe(true)
    expect(api.put).not.toHaveBeenCalled()
  })

  it('protects a directory-only change on refresh and route departure', async () => {
    const router = await openEditor()
    document.querySelector<HTMLInputElement>('[role="dialog"] input[type="checkbox"]')!.click()
    await settle()
    const folder = document.querySelector<HTMLInputElement>('#edit-new-folder-name')!
    folder.value = '期末复习'
    folder.dispatchEvent(new Event('input', { bubbles: true }))
    await settle()
    expect(tryUnload()).toBe(false)
    const first = router.push('/')
    await settle()
    button('继续编辑').click()
    await first
    expect(router.currentRoute.value.path).toBe('/upload')
    expect(folder.value).toBe('期末复习')
    const second = router.push('/')
    await settle()
    button('放弃修改').click()
    await second
    await settle()
    expect(router.currentRoute.value.path).toBe('/')
    expect(tryUnload()).toBe(true)
  })
})
