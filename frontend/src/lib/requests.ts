import { APIBase, MethodMap } from '@/types/api/base'
import { RequestEndpoints } from '@/types/api'
import { requestCaptchaProof } from '@/lib/captchaChallenge'
import {
  ACTIVATION_EMAIL_TIMEOUT_MS, networkMessage, networkErrorMessage, RequestNotSentError,
  RequestSignals, UPLOAD_RESPONSE_TIMEOUT_MS, UPLOAD_TIMEOUT_MS,
} from './requestSignal'
import { requestIdentity } from './requestIdentity'

type APIResponse<T extends APIBase> = {
  message: T['message'] extends string ? T['message'] : string
  errors?: T['errors']
  contents: T['response']
}

const parseRetryAfter = (value: string | null): number | undefined => {
  if (!value) return undefined
  const seconds = Number(value)
  if (Number.isFinite(seconds)) return Math.max(1, Math.ceil(seconds))
  const retryAt = Date.parse(value)
  if (Number.isNaN(retryAt)) return undefined
  return Math.max(1, Math.ceil((retryAt - Date.now()) / 1000))
}

const parseResponseBody = <T extends APIBase>(body: string, statusText = ''): APIResponse<T> => {
  if (!body.trim()) {
    return { message: statusText, contents: {} as T['response'] }
  }
  try {
    return JSON.parse(body) as APIResponse<T>
  } catch {
    return {
      message: statusText || '服务器返回了无法解析的响应',
      contents: {} as T['response'],
    }
  }
}

// The usual empty fallback would look like a legacy registration success.
function parseRegistration<T extends APIBase>(body: string): APIResponse<T> {
  let result: APIResponse<T>
  try {
    result = JSON.parse(body)
  } catch {
    throw new Error('无法确认注册结果')
  }
  const contents = result?.contents
  if (!contents || typeof contents !== 'object' || Array.isArray(contents)
    || ('activation_email_sent' in contents && typeof contents.activation_email_sent !== 'boolean')) {
    throw new Error('无法确认注册结果')
  }
  return result
}

function requestFailure(error: unknown): never {
  const message = networkErrorMessage(error)
  if (!message) throw error
  if (typeof error === 'object' && error && 'name' in error && error.name === 'TimeoutError') {
    throw new DOMException(message, 'TimeoutError')
  }
  throw new Error(message, { cause: error })
}

function checkAccount(status: number, errors: APIBase['errors']) {
  if (status === 409 && errors?.some(error => error.err_code === 'account_changed')) {
    window.dispatchEvent(new Event('account-changed'))
  }
}

type RequestOptions<T extends APIBase> = {
  method: MethodMap
  url: string
  query?: T['query']
  options?: RequestInit
  // Callback function to track upload progress
  onUploadProgress?: (progressEvent: { loaded: number; total?: number }) => void
  background?: boolean
  captchaRetry?: boolean
  identity?: ReturnType<typeof requestIdentity>
}

function request<T extends APIBase>(options: RequestOptions<T>) {
  const signals = new RequestSignals()
  return sendRequest<T>(options, signals).finally(() => signals.dispose())
}

async function sendRequest<T extends APIBase>({
  method,
  url,
  query,
  options,
  onUploadProgress,
  background = false,
  captchaRetry = true,
  identity = requestIdentity(),
}: RequestOptions<T>, signals: RequestSignals): Promise<{
  status: number
  data: APIResponse<T>
  content: T['response']
  errors: T['errors']
  retryAfter?: number
}> {
  let fullUrl = `${url}`
  const writing = method !== MethodMap.GET
  const registering = url === '/api/user/register/'
  // Downloads (including worker renewals), monitoring, search and email-link checks
  // can start before the first profile response. They do not edit an account.
  const bound = writing ? !url.startsWith('/api/resources/') && ![
    '/api/monitoring/', '/api/search/', '/api/captcha/', '/api/user/reset/', '/api/user/mail-reset/',
    '/api/user/mail-reset/verify/', '/api/user/register/activate/', '/api/user/username/',
  ].includes(url) : options?.credentials !== 'omit' && /^\/api\/(management|upload|message|guestbook|announcements|user\/private|user\/profile\/\d+|assessment\/course\/\d+|assessment\/user\/activities)\//.test(url)
  const signal = !bound ? options?.signal : options?.signal
    ? signals.combine(options.signal, identity.signal)
    : identity.signal
  if (signal?.aborted) throw signal.reason

  if (writing && !getCsrfToken()) {
    try {
      const csrf = await fetch('/api/user/csrf/', {
        credentials: 'include', signal: signals.withTimeout(signal),
        ...(options?.referrerPolicy && { referrerPolicy: options.referrerPolicy }),
      }).catch(requestFailure)
      if (signal?.aborted) throw signal.reason
      if (!csrf.ok) throw new Error('暂时无法提交，请重试')
    } catch (cause) {
      if (registering) throw new RequestNotSentError('注册请求尚未提交，请重试', { cause })
      throw cause
    }
  }

  const defaultOptions: RequestInit = {
    method,
    headers: {
      'Content-Type': 'application/json',
      'X-CSRFToken': getCsrfToken(),
    },
    credentials: 'include',
  }

  const mergedOptions: RequestInit = {
    ...defaultOptions,
    ...options,
    headers: {
      ...defaultOptions.headers,
      ...options?.headers,
      ...(bound ? { 'X-Expected-User': String(identity.userId) } : {}),
    },
  }

  if (query) {
    if (method === MethodMap.GET) {
      const searchParams = new URLSearchParams()
      Object.entries(query).forEach(([key, value]) => {
        if (value === undefined || value === null) return
        searchParams.set(key, String(value))
      })
      if (searchParams.size > 0) {
        fullUrl += `${fullUrl.includes('?') ? '&' : '?'}${searchParams.toString()}`
      }
    }
    else if (query instanceof FormData || query instanceof File) {
      delete (mergedOptions.headers as Record<string, string>)['Content-Type']

      // Use XHR for upload progress tracking
      if (onUploadProgress) {
        // Temporarily use XHR, as fetch currently doesn't support upload progress
        return new Promise((resolve, reject) => {
          const xhr = new XMLHttpRequest()
          xhr.open(method, fullUrl)
          xhr.withCredentials = mergedOptions.credentials === 'include'

          // Copy headers from mergedOptions
          Object.entries(mergedOptions.headers || {}).forEach(([key, value]) => {
            xhr.setRequestHeader(key, value as string)
          })

          // XHR.timeout caps the entire transfer, including time spent making progress.
          // Bound stalls instead, then give the server a separate processing deadline.
          let timer: ReturnType<typeof setTimeout>
          let loaded = 0
          const abort = () => xhr.abort()
          const cleanup = () => {
            clearTimeout(timer)
            signal?.removeEventListener('abort', abort)
          }
          const armTimeout = (processing = false) => {
            clearTimeout(timer)
            timer = setTimeout(() => {
              reject(new Error(processing ? '服务器处理超时' : '上传长时间没有进展'))
              xhr.abort()
            }, processing ? UPLOAD_RESPONSE_TIMEOUT_MS : UPLOAD_TIMEOUT_MS)
          }
          xhr.upload.onprogress = event => {
            if (event.loaded > loaded) {
              loaded = event.loaded
              armTimeout()
            }
            onUploadProgress({ loaded: event.loaded, total: event.lengthComputable ? event.total : undefined })
          }
          xhr.upload.onload = () => armTimeout(true)

          // Handle response
          xhr.onload = () => {
            const result = parseResponseBody<T>(xhr.responseText, xhr.statusText)
            checkAccount(xhr.status, result.errors)
            resolve({
              status: xhr.status,
              data: result,
              content: result.contents,
              errors: result.errors as T['errors'],
              retryAfter: parseRetryAfter(xhr.getResponseHeader('Retry-After')),
            })
          }

          xhr.onerror = () => reject(new Error(networkMessage))
          xhr.onabort = () => reject(new Error('上传已取消'))
          if (signal?.aborted) { reject(signal.reason); return }
          signal?.addEventListener('abort', abort, { once: true })
          xhr.onloadend = cleanup
          armTimeout()
          try {
            xhr.send(query)
          } catch (err) {
            cleanup()
            reject(err)
          }
        })
      }

      mergedOptions.body = query
    } else {
      mergedOptions.body = JSON.stringify(query)
    }
  }

  try {
    const sendsActivation = registering || url === '/api/user/active/'
    const timeout = query instanceof FormData || query instanceof File
      ? UPLOAD_TIMEOUT_MS
      : sendsActivation ? ACTIVATION_EMAIL_TIMEOUT_MS : undefined
    mergedOptions.signal = signals.withTimeout(signal, timeout)
    const response = await fetch(fullUrl, mergedOptions).catch(requestFailure)
    const body = await response.text().catch(requestFailure)
    const result = registering && response.ok ? parseRegistration<T>(body) : parseResponseBody<T>(body, response.statusText)
    if (signal?.aborted) throw signal.reason
    checkAccount(response.status, result.errors)

    const captchaScope = response.status === 429
      ? (result.contents as { captcha_scope?: string } | undefined)?.captcha_scope
      : undefined
    if (!background && captchaRetry && captchaScope) {
      const proof = await requestCaptchaProof(captchaScope)
      if (proof) {
        return request<T>({
          method,
          url,
          query,
          options: {
            ...options,
            headers: { ...options?.headers, 'X-Captcha-Proof': proof },
          },
          onUploadProgress,
          captchaRetry: false,
          identity,
        })
      }
    }

    return {
      status: response.status,
      data: result,
      content: result.contents,
      errors: result.errors as T['errors'],
      retryAfter: parseRetryAfter(response.headers?.get('Retry-After') ?? null),
    }
  } catch (error) {
    if (!background && !signal?.aborted) console.error('Request failed:', error)
    throw error
  }
}

function getCsrfToken(): string {
  return (
    document.cookie
      .split('; ')
      .find((row) => row.startsWith('csrftoken='))
      ?.split('=')[1] || ''
  )
}

const fillURL = (url: string, params: any) => {
  let filledURL = url
  if (!params) return filledURL

  Object.entries(params).forEach(([key, value]) => {
    filledURL = filledURL.replace(`:${key}`, encodeURIComponent(String(value)))
  })

  return filledURL
}

export const api = {
  get: <Path extends keyof RequestEndpoints[MethodMap.GET]>({
    url,
    params,
    query,
    options,
  }: {
    url: Path
    params?: 'params' extends keyof RequestEndpoints[MethodMap.GET][Path]
      ? RequestEndpoints[MethodMap.GET][Path]['params']
      : never
    query?: 'query' extends keyof RequestEndpoints[MethodMap.GET][Path]
      ? RequestEndpoints[MethodMap.GET][Path]['query']
      : never
    options?: RequestInit
  }) => {
    return request<RequestEndpoints[MethodMap.GET][Path]>({
      method: MethodMap.GET,
      url: fillURL(url, params),
      query,
      options,
    })
  },
  post: <Path extends keyof RequestEndpoints[MethodMap.POST]>({
    url,
    params,
    query,
    options,
    onUploadProgress,
    background,
  }: {
    url: Path
    params?: 'params' extends keyof RequestEndpoints[MethodMap.POST][Path]
      ? RequestEndpoints[MethodMap.POST][Path]['params']
      : never
    query?: 'query' extends keyof RequestEndpoints[MethodMap.POST][Path]
      ? RequestEndpoints[MethodMap.POST][Path]['query']
      : never
    options?: RequestInit
    onUploadProgress?: (progressEvent: { loaded: number; total?: number }) => void
    /** Best-effort requests never prompt for CAPTCHA, retry or log failures. */
    background?: boolean
  }) => {
    return request<RequestEndpoints[MethodMap.POST][Path]>({
      method: MethodMap.POST,
      url: fillURL(url, params),
      query,
      options,
      onUploadProgress,
      background,
    })
  },
  put: <Path extends keyof RequestEndpoints[MethodMap.PUT]>({
    url,
    params,
    query,
    options,
    onUploadProgress,
  }: {
    url: Path
    params?: 'params' extends keyof RequestEndpoints[MethodMap.PUT][Path]
      ? RequestEndpoints[MethodMap.PUT][Path]['params']
      : never
    query?: 'query' extends keyof RequestEndpoints[MethodMap.PUT][Path]
      ? RequestEndpoints[MethodMap.PUT][Path]['query']
      : never
    options?: RequestInit
    onUploadProgress?: (progressEvent: { loaded: number; total?: number }) => void
  }) => {
    return request<RequestEndpoints[MethodMap.PUT][Path]>({
      method: MethodMap.PUT,
      url: fillURL(url, params),
      query,
      options,
      onUploadProgress,
    })
  },
  delete: <Path extends keyof RequestEndpoints[MethodMap.DELETE]>({
    url,
    params,
    query,
    options,
  }: {
    url: Path
    params?: 'params' extends keyof RequestEndpoints[MethodMap.DELETE][Path]
      ? RequestEndpoints[MethodMap.DELETE][Path]['params']
      : never
    query?: 'query' extends keyof RequestEndpoints[MethodMap.DELETE][Path]
      ? RequestEndpoints[MethodMap.DELETE][Path]['query']
      : never
    options?: RequestInit
  }) => {
    return request<RequestEndpoints[MethodMap.DELETE][Path]>({
      method: MethodMap.DELETE,
      url: fillURL(url, params),
      query,
      options,
    })
  },
}
