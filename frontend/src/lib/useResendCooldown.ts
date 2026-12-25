import { onBeforeUnmount, ref } from 'vue'

export function useResendCooldown() {
  const remaining = ref(0)
  let disposed = false
  let timer: ReturnType<typeof setInterval> | undefined
  function clear() {
    if (timer !== undefined) clearInterval(timer)
    timer = undefined
    remaining.value = 0
  }
  function start(seconds = 60) {
    if (disposed) return
    clear()
    remaining.value = Number.isFinite(seconds) && seconds > 0 ? Math.ceil(seconds) : 60
    const deadline = Date.now() + remaining.value * 1000
    timer = setInterval(() => {
      remaining.value = Math.max(0, Math.ceil((deadline - Date.now()) / 1000))
      if (!remaining.value) clear()
    }, 1000)
  }
  onBeforeUnmount(() => { disposed = true; clear() })
  return { remaining, start, clear }
}
