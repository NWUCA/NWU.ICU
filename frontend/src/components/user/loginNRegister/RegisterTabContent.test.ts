import { afterEach, describe, expect, it, vi } from 'vitest'
import { createApp, nextTick, type App } from 'vue'
import { api } from '@/lib/requests'
import RegisterTabContent from './RegisterTabContent.vue'

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn() } }))

let app: App | undefined
const host = document.createElement('div')
const flush = async () => {
  for (let i = 0; i < 8; i++) { await Promise.resolve(); await nextTick() }
}
const input = (name: string) => host.querySelector<HTMLInputElement>(`#register-${name}`)!
const fill = (name: string, value: string) => {
  input(name).value = value
  input(name).dispatchEvent(new Event('input'))
}
const submit = async () => {
  host.querySelector('form')!.dispatchEvent(new Event('submit', { cancelable: true }))
  await flush()
}
afterEach(() => {
  app?.unmount()
  vi.useRealTimers()
  vi.resetAllMocks()
})

describe('registration captcha', () => {
  it('checks the school domain locally, then refreshes consumed captchas on any server rejection', async () => {
    vi.useFakeTimers()
    const success = vi.fn()
    const captcha = (key: string) => ({ status: 200, content: { key, image_url: `/${key}.png` } } as never)
    vi.mocked(api.get).mockResolvedValueOnce(captcha('initial')).mockResolvedValueOnce(captcha('retry'))
    vi.mocked(api.post).mockResolvedValueOnce({ status: 400, errors: [{ field: 'email', err_msg: '邮箱重复' }] } as never)
      .mockResolvedValueOnce({ status: 200, content: {} } as never)
    app = createApp(RegisterTabContent, { onRegisterSuccess: success })
    app.mount(host)
    await flush()
    fill('username', 'Student001')
    fill('password', 'MyPassword1')
    fill('repeat-password', 'MyPassword1')
    fill('email', 'student@stumail.nwu.edu.cn')
    fill('captcha', 'first')
    await flush()
    await submit()
    expect(api.post).not.toHaveBeenCalled()
    expect(host.textContent).toContain('校外邮箱')
    fill('email', 'student@example.com')
    await flush()
    await submit()
    expect(api.post).toHaveBeenCalledOnce()
    expect(host.textContent).toContain('邮箱重复')
    expect(api.get).toHaveBeenCalledTimes(2)
    expect(input('captcha').value).toBe('')
    fill('email', 'another@example.com')
    fill('captcha', 'second')
    await flush()
    await submit()
    expect(api.post).toHaveBeenLastCalledWith({
      url: '/api/user/register/', query: expect.objectContaining({ captcha_key: 'retry', captcha_value: 'second' }),
    })
    expect(success).toHaveBeenCalledOnce()
  })
})
