import { afterEach, describe, expect, it, vi } from 'vitest'
import { createApp, nextTick, type App } from 'vue'
import { api } from '@/lib/requests'
import { RequestNotSentError } from '@/lib/requestSignal'
import LoginForm from './LoginForm.vue'
import RegisterTabContent from './RegisterTabContent.vue'

vi.mock('@/lib/requests', () => ({ api: { get: vi.fn(), post: vi.fn() } }))
vi.mock('vue-router', () => ({ useRouter: () => ({ push: vi.fn() }) }))

let app: App | undefined
const host = document.createElement('div')
const flush = async () => {
  for (let i = 0; i < 8; i++) { await Promise.resolve(); await nextTick() }
}
const input = (name: string, mode = 'register') => host.querySelector<HTMLInputElement>(`#${mode}-${name}`)!
const fill = (name: string, value: string, mode = 'register') => {
  const field = input(name, mode)
  field.value = value
  field.dispatchEvent(new Event('input'))
}
const captcha = (key: string) => ({ status: 200, content: { key, image_url: `/${key}.png` } } as never)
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

describe('registration outcome in the login form', () => {
  const switchMode = async () => {
    host.querySelector<HTMLButtonElement>('footer button')!.click()
    await flush()
  }
  const submitRegistration = async () => {
    vi.useFakeTimers()
    vi.mocked(api.get).mockResolvedValueOnce(captcha('initial')).mockResolvedValueOnce(captcha('retry'))
    app = createApp(LoginForm)
    app.mount(host)
    await switchMode()
    fill('username', 'Student001')
    fill('password', 'MyPassword1')
    fill('repeat-password', 'MyPassword1')
    fill('email', 'student@example.com')
    fill('captcha', 'first')
    await submit()
    expect(api.post).toHaveBeenCalledOnce()
  }
  const register = async () => {
    await submitRegistration()
    expect(api.get).toHaveBeenCalledOnce()
    expect(host.querySelector('form')).toBeNull()
  }

  it('keeps the form and unused captcha when submission never started', async () => {
    vi.mocked(api.post).mockRejectedValueOnce(new RequestNotSentError('注册请求尚未提交，请重试'))
    await submitRegistration()
    expect(host.textContent).toContain('注册请求尚未提交')
    expect(input('username').value).toBe('Student001')
    expect(input('captcha').value).toBe('first')
    expect(api.get).toHaveBeenCalledOnce()
  })

  it('keeps a regular 503 busy error on the form and refreshes the captcha', async () => {
    vi.mocked(api.post).mockResolvedValueOnce({
      status: 503, errors: [{ field: 'server', err_code: 'busy', err_msg: '服务繁忙' }],
    } as never)
    await submitRegistration()
    expect(host.textContent).toContain('服务繁忙')
    expect(host.textContent).not.toContain('账号已创建')
    expect(input('captcha').value).toBe('')
    expect(api.get).toHaveBeenCalledTimes(2)
  })

  it.each([{ activation_email_sent: true }, {}])('keeps the activation instructions for %j', async (content) => {
    vi.mocked(api.post).mockResolvedValueOnce({ status: 200, content } as never)
    await register()
    expect(host.textContent).toContain('点击激活链接完成账号激活')
    expect(host.textContent).not.toContain('发送失败')
  })

  it('recognizes the legacy post-commit email error', async () => {
    vi.mocked(api.post).mockResolvedValueOnce({
      status: 503, errors: [{ field: 'email', err_code: 'send_reset_password_email_error' }],
    } as never)
    await register()
    expect(host.textContent).toContain('账号已创建，激活邮件发送失败')
  })

  it('lets the new user request another activation email through login without registering again', async () => {
    vi.mocked(api.post)
      .mockResolvedValueOnce({ status: 200, content: { activation_email_sent: false } } as never)
      .mockResolvedValueOnce({ status: 403, errors: [{ field: 'user', err_code: 'not_active' }] } as never)
      .mockResolvedValueOnce({ status: 200 } as never)
    await register()
    expect(host.textContent).toContain('账号已创建，激活邮件发送失败，无需重复注册')
    expect(host.textContent).toContain('重新发送激活邮件')
    expect(host.textContent).not.toContain('请检查你的邮箱')
    await switchMode()
    expect(input('password', 'login').value).toBe('')
    fill('username', 'Student001', 'login')
    fill('password', 'MyPassword1', 'login')
    await submit()
    expect(api.post).toHaveBeenCalledTimes(2)
    const resend = [...host.querySelectorAll('button')].find(button => button.textContent?.trim() === '重新发送激活邮件')
    resend!.click()
    await flush()
    expect(api.post).toHaveBeenLastCalledWith({
      url: '/api/user/active/', query: { username: 'Student001', password: 'MyPassword1' },
    })
    expect(host.textContent).toContain('激活邮件已发送')
  })

  it.each(['timeout', 'gateway'])('asks the user to confirm by logging in on %s failure', async (failure) => {
    if (failure === 'timeout') vi.mocked(api.post).mockRejectedValueOnce(new DOMException('', 'TimeoutError'))
    else vi.mocked(api.post).mockResolvedValueOnce({ status: 504 } as never)
    await register()
    expect(host.textContent).toContain('无法确认账号是否已创建')
    expect(host.textContent).toContain('尝试登录')
    expect(host.textContent).not.toMatch(/注册成功|注册失败|账号已创建/)
    await switchMode()
    expect(input('username', 'login')).not.toBeNull()
  })
})
