export const REQUEST_TIMEOUT_MS = 15_000
export const UPLOAD_TIMEOUT_MS = 60_000
export const UPLOAD_RESPONSE_TIMEOUT_MS = 300_000

export function requestSignal(signal?: AbortSignal | null, timeout = REQUEST_TIMEOUT_MS) {
  const deadline = AbortSignal.timeout(timeout)
  return signal ? AbortSignal.any([signal, deadline]) : deadline
}

export const networkMessage = '网络连接异常，请检查网络后重试'

export function networkErrorMessage(error: unknown) {
  if (!error || typeof error !== 'object' || !('name' in error)) return
  if (error.name === 'TypeError' || error.name === 'NetworkError') return networkMessage
  if (error.name === 'TimeoutError') return '请求超时，请稍后重试'
}

export function requestErrorMessage(error: unknown, fallback: string) {
  return networkErrorMessage(error) ?? (error instanceof Error && error.constructor === Error ? error.message : fallback)
}
