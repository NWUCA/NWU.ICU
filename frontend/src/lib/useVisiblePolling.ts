import { onMounted, onUnmounted } from 'vue'

// Each caller guards its own in-flight requests, including manual refreshes.
export function useVisiblePolling(poll: () => void, intervalMs: number, { immediate = true } = {}) {
  let timer: ReturnType<typeof setInterval> | undefined
  const sync = () => {
    if (document.hidden) {
      clearInterval(timer)
      timer = undefined
    } else if (timer === undefined) {
      timer = setInterval(poll, intervalMs)
      if (immediate) poll()
    }
  }

  onMounted(() => {
    document.addEventListener('visibilitychange', sync)
    sync()
  })
  onUnmounted(() => {
    document.removeEventListener('visibilitychange', sync)
    clearInterval(timer)
  })
}
