import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { api } from './requests'
import { registerCaptchaChallengeHandler } from './captchaChallenge'
import { requestIdentity, setRequestIdentity } from './requestIdentity'
import { RequestNotSentError } from './requestSignal'

afterEach(() => {
  setRequestIdentity(0)
  vi.useRealTimers()
  vi.restoreAllMocks()
  registerCaptchaChallengeHandler(undefined)
  vi.unstubAllGlobals()
})

describe('bounded requests', () => {
  it('translates network failures while keeping the original cause', async () => {
    const cause = new TypeError('Failed to fetch')
    vi.stubGlobal('fetch', vi.fn().mockRejectedValue(cause))
    vi.spyOn(console, 'error').mockImplementation(() => {})
    await expect(api.get({ url: '/api/user/profile/' })).rejects.toMatchObject({
      message: '网络连接异常，请检查网络后重试', cause,
    })
  })

  it('binds personalized review data without blocking initial session discovery', async () => {
    setRequestIdentity(7)
    const fetchMock = vi.fn().mockResolvedValue({ status: 200, text: async () => '{}' })
    vi.stubGlobal('fetch', fetchMock)
    await api.get({ url: '/api/assessment/course/:id/', params: { id: 42 }, query: {} })
    await api.get({ url: '/api/user/profile/:id/', params: { id: 7 } })
    await api.get({ url: '/api/guestbook/:id/', params: { id: 12 } })
    await api.get({ url: '/api/announcements/:id/', params: { id: 18 } })
    await api.get({ url: '/api/user/profile/' })
    expect(fetchMock.mock.calls.map(call => call[1].headers['X-Expected-User'])).toEqual(['7', '7', '7', '7', undefined])
  })

  it('loads public home previews without waiting for account discovery', async () => {
    const fetchMock = vi.fn().mockResolvedValue({ status: 200, text: async () => '{}' })
    vi.stubGlobal('fetch', fetchMock)
    for (const url of ['/api/guestbook/', '/api/announcements/'] as const) {
      await api.get({ url, query: { page: 1, pageSize: 1 }, options: { credentials: 'omit' } })
      const init = fetchMock.mock.lastCall![1]
      expect(init.credentials).toBe('omit')
      expect(init.headers['X-Expected-User']).toBeUndefined()
    }
  })

  it('binds writes to the confirmed profile independently of the current cookie', async () => {
    setRequestIdentity(7)
    document.cookie = 'csrftoken=new-session; path=/'
    const fetchMock = vi.fn().mockResolvedValue({ status: 200, text: async () => '{}' })
    vi.stubGlobal('fetch', fetchMock)
    await api.post({ url: '/api/user/profile/', query: { bio: null } })
    expect(fetchMock.mock.calls[0][1].headers).toMatchObject({
      'X-CSRFToken': 'new-session', 'X-Expected-User': '7',
    })
    setRequestIdentity(0)
    await api.post({ url: '/api/upload/request/', query: new FormData() })
    expect(fetchMock.mock.calls[1][1].headers['X-Expected-User']).toBe('0')
    await api.post({ url: '/api/resources/file/report/', background: true })
    expect(fetchMock.mock.calls[2][1].headers['X-Expected-User']).toBeUndefined()
  })

  it('does not replay a challenge after a switch, even if the initial account comes back', async () => {
    setRequestIdentity(1)
    document.cookie = 'csrftoken=valid; path=/'
    const fetchMock = vi.fn().mockResolvedValue({
      status: 429, text: async () => JSON.stringify({ contents: { captcha_scope: 'review_write' } }),
    })
    vi.stubGlobal('fetch', fetchMock)
    registerCaptchaChallengeHandler(async () => {
      setRequestIdentity(2)
      setRequestIdentity(1)
      return 'proof'
    })
    await expect(api.post({ url: '/api/assessment/review/', query: {} as never }))
      .rejects.toMatchObject({ name: 'AbortError' })
    expect(fetchMock).toHaveBeenCalledOnce()
  })
  const waitForAbort = (signal: AbortSignal) => new Promise<never>((_resolve, reject) => {
    if (signal.aborted) reject(signal.reason)
    else signal.addEventListener('abort', () => reject(signal.reason), { once: true })
  })

  it.each(['caller', 'account', 'deadline'])('preserves %s cancellation without AbortSignal.any', async source => {
    const caller = new AbortController()
    const deadline = new AbortController()
    vi.stubGlobal('AbortSignal', { timeout: () => deadline.signal })
    vi.stubGlobal('fetch', vi.fn((_url, options) => waitForAbort(options.signal)))
    setRequestIdentity(7)
    const pending = api.get({ url: '/api/message/unread/', options: { signal: caller.signal } })
    const assertion = expect(pending).rejects.toMatchObject({ name: source === 'deadline' ? 'TimeoutError' : 'AbortError' })
    if (source === 'caller') caller.abort()
    else if (source === 'account') setRequestIdentity(8)
    else deadline.abort(new DOMException('timeout', 'TimeoutError'))
    await assertion
  })

  it('releases fallback abort listeners when the response succeeds', async () => {
    vi.stubGlobal('AbortSignal', { timeout: AbortSignal.timeout })
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json({ contents: {} })))
    const account = requestIdentity().signal
    const add = vi.spyOn(account, 'addEventListener')
    const remove = vi.spyOn(account, 'removeEventListener')
    const controller = new AbortController()
    await api.get({ url: '/api/message/unread/', options: { signal: controller.signal } })
    expect(add).toHaveBeenCalledOnce()
    expect(remove).toHaveBeenCalledWith('abort', add.mock.calls[0][1])
  })

  it('times out while reading the response body without repeating a write', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const deadline = new AbortController()
    const timeout = vi.spyOn(AbortSignal, 'timeout').mockReturnValue(deadline.signal)
    const fetchMock = vi.fn().mockImplementation(async (_url, options) => ({
      status: 200, text: () => waitForAbort(options.signal),
    }))
    vi.stubGlobal('fetch', fetchMock)
    const pending = api.post({ url: '/api/assessment/review/', query: {} as never })
    const assertion = expect(pending).rejects.toMatchObject({ name: 'TimeoutError' })
    await Promise.resolve()
    deadline.abort(new DOMException('timeout', 'TimeoutError'))
    await assertion
    expect(timeout).toHaveBeenCalledWith(15_000)
    expect(fetchMock).toHaveBeenCalledOnce()
  })

  it('preserves caller cancellation in addition to the timeout', async () => {
    const controller = new AbortController()
    const fetchMock = vi.fn().mockImplementation((_url, options) => waitForAbort(options.signal))
    vi.stubGlobal('fetch', fetchMock)
    const pending = api.get({ url: '/api/user/profile/', options: { signal: controller.signal } })
    const assertion = expect(pending).rejects.toMatchObject({ name: 'AbortError' })
    controller.abort()
    await assertion
    expect(fetchMock).toHaveBeenCalledOnce()
  })

  it('bounds the CSRF step and never submits if it times out', async () => {
    document.cookie = 'csrftoken=; Max-Age=0; path=/'
    const deadline = new AbortController()
    vi.spyOn(AbortSignal, 'timeout').mockReturnValue(deadline.signal)
    const fetchMock = vi.fn().mockImplementation((_url, options) => waitForAbort(options.signal))
    vi.stubGlobal('fetch', fetchMock)
    const pending = api.post({ url: '/api/assessment/review/', query: {} as never })
    const assertion = expect(pending).rejects.toMatchObject({ name: 'TimeoutError' })
    deadline.abort(new DOMException('timeout', 'TimeoutError'))
    await assertion
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith('/api/user/csrf/', expect.anything())
  })

  it.each(['/api/user/register/', '/api/user/active/'] as const)('allows time for SMTP on %s', async (url) => {
    document.cookie = 'csrftoken=test-token; path=/'
    const timeout = vi.spyOn(AbortSignal, 'timeout')
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue(Response.json({ contents: {} })))
    await expect(api.post({ url, query: {} as never })).resolves.toMatchObject({ status: 200, content: {} })
    expect(timeout).toHaveBeenCalledWith(30_000)
  })

  it('distinguishes a failed CSRF request from a lost registration response', async () => {
    document.cookie = 'csrftoken=; Max-Age=0; path=/'
    const fetchMock = vi.fn().mockRejectedValueOnce(new TypeError('offline'))
    vi.stubGlobal('fetch', fetchMock)
    await expect(api.post({ url: '/api/user/register/', query: {} as never })).rejects.toBeInstanceOf(RequestNotSentError)
    expect(fetchMock).toHaveBeenCalledExactlyOnceWith('/api/user/csrf/', expect.anything())
  })

  it.each(['', '<html>', '{}', '{"contents":null}', '{"contents":{"activation_email_sent":"false"}}'])('does not treat an invalid 200 registration response as success: %j', async body => {
    document.cookie = 'csrftoken=test-token; path=/'
    vi.spyOn(console, 'error').mockImplementation(() => {})
    const fetchMock = vi.fn().mockResolvedValue(new Response(body))
    vi.stubGlobal('fetch', fetchMock)
    await expect(api.post({ url: '/api/user/register/', query: {} as never })).rejects.toThrow('无法确认注册结果')
    expect(fetchMock).toHaveBeenCalledOnce()
  })

  it('uses the longer upload deadline for file bodies', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const timeout = vi.spyOn(AbortSignal, 'timeout')
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({ status: 200, text: async () => '{}' }))
    await api.post({ url: '/api/assessment/review/', query: new FormData() as never })
    expect(timeout).toHaveBeenCalledWith(60_000)
  })
})

describe('upload deadlines', () => {
  const makeXHR = () => ({
    open: vi.fn(), send: vi.fn(), setRequestHeader: vi.fn(), getResponseHeader: () => null,
    timeout: 0, status: 201, responseText: '{"contents":{}}',
    upload: { onprogress: (_event: { loaded: number }) => {}, onload: () => {} },
    onload: () => {}, onloadend: () => {}, onabort: () => {},
    abort: vi.fn(() => { xhr.onabort(); xhr.onloadend() }),
  })
  let xhr: ReturnType<typeof makeXHR>
  const submit = (signal?: AbortSignal) => api.post({
    url: '/api/upload/request/', query: new FormData(), onUploadProgress: vi.fn(), options: { signal },
  })

  beforeEach(() => {
    vi.useFakeTimers()
    document.cookie = 'csrftoken=test-token; path=/'
    xhr = makeXHR()
    vi.stubGlobal('XMLHttpRequest', vi.fn(function () { return xhr }))
  })

  it('cancels an account-bound XHR as soon as the account changes', async () => {
    setRequestIdentity(1)
    const pending = submit()
    expect(xhr.setRequestHeader).toHaveBeenCalledWith('X-Expected-User', '1')
    setRequestIdentity(2)
    await expect(pending).rejects.toThrow('上传已取消')
    expect(xhr.abort).toHaveBeenCalledOnce()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('allows slow transfers and server processing to each exceed one minute', async () => {
    const pending = submit()
    expect(xhr.timeout).toBe(0)
    for (const loaded of [1, 2, 3]) {
      vi.advanceTimersByTime(50_000)
      xhr.upload.onprogress({ loaded })
    }
    xhr.upload.onload()
    vi.advanceTimersByTime(90_000)
    xhr.onload()
    xhr.onloadend()
    await expect(pending).resolves.toMatchObject({ status: 201 })
    expect(xhr.abort).not.toHaveBeenCalled()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('cancels a stalled edit even when the browser repeats progress events', async () => {
    const pending = api.put({
      url: '/api/upload/request/:requestId/', params: { requestId: 1 },
      query: new FormData(), onUploadProgress: vi.fn(),
    })
    xhr.upload.onprogress({ loaded: 100 })
    vi.advanceTimersByTime(59_000)
    xhr.upload.onprogress({ loaded: 100 })
    vi.advanceTimersByTime(1_000)
    await expect(pending).rejects.toThrow('上传长时间没有进展')
    expect(xhr.abort).toHaveBeenCalledOnce()
    expect(vi.getTimerCount()).toBe(0)
  })

  it('bounds the server wait after the upload finishes', async () => {
    const pending = submit()
    xhr.upload.onload()
    vi.advanceTimersByTime(300_000)
    await expect(pending).rejects.toThrow('服务器处理超时')
    expect(xhr.abort).toHaveBeenCalledOnce()
  })

  it('clears pending deadlines on cancellation and synchronous send failure', async () => {
    const controller = new AbortController()
    const pending = submit(controller.signal)
    controller.abort()
    await expect(pending).rejects.toThrow('上传已取消')
    expect(vi.getTimerCount()).toBe(0)
    xhr.send.mockImplementationOnce(() => { throw new Error('send failed') })
    await expect(submit()).rejects.toThrow('send failed')
    expect(vi.getTimerCount()).toBe(0)
  })
})

describe('API request query serialization', () => {
  it('omits undefined optional GET parameters', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      status: 200,
      statusText: 'OK',
      text: async () => JSON.stringify({
        message: '',
        contents: { page: 1, max_page: 1, count: 0, results: [] },
      }),
    })
    vi.stubGlobal('fetch', fetchMock)

    await api.get({
      url: '/api/management/reports/',
      query: {
        status: 'pending',
        board: undefined,
        page: 1,
        pageSize: 10,
      },
    })

    expect(fetchMock).toHaveBeenCalledOnce()
    expect(fetchMock.mock.calls[0][0]).toBe(
      '/api/management/reports/?status=pending&page=1&pageSize=10',
    )
  })

  it('exposes the server Retry-After delay', async () => {
    const fetchMock = vi.fn().mockResolvedValue({
      status: 429,
      statusText: 'Too Many Requests',
      headers: new Headers({ 'Retry-After': '23' }),
      text: async () => JSON.stringify({ message: '', errors: [], contents: {} }),
    })
    vi.stubGlobal('fetch', fetchMock)

    const response = await api.get({
      url: '/api/management/reports/',
      query: { page: 1, pageSize: 10 },
    })

    expect(response.retryAfter).toBe(23)
  })
})

describe('CAPTCHA step-up retry', () => {
  it('never prompts, retries or logs for best-effort transfer reports', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const log = vi.spyOn(console, 'error').mockImplementation(() => {})
    const challenge = vi.fn().mockResolvedValue('signed-proof')
    registerCaptchaChallengeHandler(challenge)
    const fetchMock = vi.fn()
      .mockResolvedValueOnce({
        status: 429,
        text: async () => JSON.stringify({ contents: { captcha_scope: 'file_download' } }),
      })
      .mockRejectedValueOnce(new Error('offline'))
    vi.stubGlobal('fetch', fetchMock)
    const report = () => api.post({ url: '/api/resources/file/report/', background: true })
    await expect(report()).resolves.toMatchObject({ status: 429 })
    await expect(report()).rejects.toThrow('offline')
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(challenge).not.toHaveBeenCalled()
    expect(log).not.toHaveBeenCalled()
  })

  it('opens the challenge and retries the rejected request exactly once with proof', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const fetchMock = vi.fn()
      .mockResolvedValueOnce({
        status: 429,
        statusText: 'Too Many Requests',
        text: async () => JSON.stringify({
          message: '',
          errors: [{ field: 'captcha', err_code: 'captcha_required', err_msg: '请验证' }],
          contents: { captcha_scope: 'review_write' },
        }),
      })
      .mockResolvedValueOnce({
        status: 201,
        statusText: 'Created',
        text: async () => JSON.stringify({ message: '', errors: [], contents: { review_id: 1 } }),
      })
    vi.stubGlobal('fetch', fetchMock)
    const challenge = vi.fn().mockResolvedValue('signed-proof')
    registerCaptchaChallengeHandler(challenge)

    const response = await api.post({
      url: '/api/assessment/review/',
      query: {} as never,
    })

    expect(response.status).toBe(201)
    expect(challenge).toHaveBeenCalledOnce()
    expect(challenge).toHaveBeenCalledWith('review_write')
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(fetchMock.mock.calls[1][1].headers).toMatchObject({
      'X-Captcha-Proof': 'signed-proof',
    })
  })

  it('does not enter a retry loop when the proof retry is rejected', async () => {
    document.cookie = 'csrftoken=test-token; path=/'
    const throttled = {
      status: 429,
      statusText: 'Too Many Requests',
      text: async () => JSON.stringify({ contents: { captcha_scope: 'reply_write' } }),
    }
    const fetchMock = vi.fn().mockResolvedValue(throttled)
    vi.stubGlobal('fetch', fetchMock)
    const challenge = vi.fn().mockResolvedValue('one-proof')
    registerCaptchaChallengeHandler(challenge)

    const response = await api.post({
      url: '/api/assessment/reply/',
      query: {} as never,
    })

    expect(response.status).toBe(429)
    expect(fetchMock).toHaveBeenCalledTimes(2)
    expect(challenge).toHaveBeenCalledOnce()
  })
})
