export const REQUEST_TIMEOUT_MS = 15_000
// Registration and resend also wait for SMTP, which alone can take 15 seconds.
export const ACTIVATION_EMAIL_TIMEOUT_MS = 30_000
export const UPLOAD_TIMEOUT_MS = 60_000
export const UPLOAD_RESPONSE_TIMEOUT_MS = 300_000

export class RequestNotSentError extends Error {}

// Some browsers support AbortSignal.timeout but not AbortSignal.any. Keep the
// fallback listeners scoped to one request, especially on the long-lived account signal.
export class RequestSignals {
  private readonly cleanups: (() => void)[] = []

  combine(first: AbortSignal, second: AbortSignal): AbortSignal {
    if (typeof AbortSignal.any === 'function') return AbortSignal.any([first, second])
    if (first.aborted || first === second) return first
    if (second.aborted) return second

    const controller = new AbortController()
    const abort = (event: Event) => {
      cleanup()
      controller.abort((event.currentTarget as AbortSignal).reason)
    }
    const cleanup = () => {
      first.removeEventListener('abort', abort)
      second.removeEventListener('abort', abort)
    }
    first.addEventListener('abort', abort)
    second.addEventListener('abort', abort)
    this.cleanups.push(cleanup)
    return controller.signal
  }

  withTimeout(signal?: AbortSignal | null, timeout = REQUEST_TIMEOUT_MS) {
    const deadline = AbortSignal.timeout(timeout)
    return signal ? this.combine(signal, deadline) : deadline
  }

  dispose() {
    for (const cleanup of this.cleanups) cleanup()
    this.cleanups.length = 0
  }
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
