import { onScopeDispose, ref } from 'vue'

export const errorMessage = (errors: Array<{ err_msg: string }> | undefined, fallback: string) => errors?.[0]?.err_msg || fallback

type ReadResponse<T> = {
  status: number
  errors?: { err_msg: string }[]
  content: T
}

// Only the visible tab's latest read owns its loading, retry and error state.
// Writes have their own lifetimes and must not be aborted with the view.
export function useSectionLoader(onExpired: () => Promise<void>, expiredStatuses = [403]) {
  const loading = ref(false)
  const failed = ref(false)
  const error = ref('')
  let current: AbortController | undefined

  function reset() {
    current?.abort()
    current = undefined
    loading.value = false
    failed.value = false
    error.value = ''
  }
  onScopeDispose(reset)

  async function load<T, R>(
    fallback: string,
    request: (signal: AbortSignal) => Promise<ReadResponse<T>>,
    apply: (data: T) => R,
  ) {
    reset()
    current = new AbortController()
    const { signal } = current
    loading.value = true
    try {
      const response = await request(signal)
      if (signal.aborted) return
      if (expiredStatuses.includes(response.status)) {
        await onExpired()
        return
      }
      if (response.status !== 200) throw new Error(errorMessage(response.errors, fallback))
      return apply(response.content)
    } catch (reason) {
      if (signal.aborted) return
      failed.value = true
      error.value = reason instanceof Error ? reason.message : fallback
    } finally {
      if (!signal.aborted) loading.value = false
    }
  }

  return { load, reset, loading, failed, error }
}
