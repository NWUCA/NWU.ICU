import { computed, onUnmounted, ref, watch, type Ref } from 'vue'
import { useEventListener, useMutationObserver, useResizeObserver } from '@vueuse/core'
import { api } from './requests'
import { hasOpenModal } from './useModalLayer'
import type { APIUserMessageDetail } from '@/types/api/messages/inbox'

type Snapshot = Pick<APIUserMessageDetail['response'], 'last_read_message_id' | 'unread_count' | 'snapshot_latest_message_id'>

// A receipt covers a prefix of the conversation. Never cross an unseen
// incoming message, even if a later one is visible after a fast scroll.
export function useChatReading(
  pane: Readonly<Ref<HTMLElement | null>>,
  report: (peer: number, through: number, remaining: number, snapshot: number) => void,
) {
  const through = ref(0)
  const missedAbove = ref(false)
  const obscured = () => document.hidden || hasOpenModal.value || !!pane.value?.closest('[inert], [aria-hidden="true"]')
  const seen = new Set<number>()
  let session = { peer: 0 }
  let sending = false
  let timer: ReturnType<typeof setTimeout> | undefined

  function reset(peer: number) {
    clearTimeout(timer)
    session = { peer }
    through.value = 0
    missedAbove.value = false
    sending = false
    seen.clear()
  }

  function sync(state: Snapshot, initial = false) {
    if (!(state.last_read_message_id > through.value)) return
    through.value = state.last_read_message_id
    for (const id of seen) if (id <= through.value) seen.delete(id)
    if (!initial) report(session.peer, through.value, state.unread_count, state.snapshot_latest_message_id)
  }

  async function confirm() {
    if (sending || obscured() || !pane.value || !session.peer) return
    let end = through.value
    for (const row of pane.value.querySelectorAll<HTMLElement>('[data-incoming]')) {
      const id = Number(row.dataset.incoming)
      if (id <= through.value) continue
      if (!seen.has(id)) break
      end = id
    }
    if (end <= through.value) return
    const current = session
    sending = true
    let advanced = false
    try {
      const response = await api.post({
        url: '/api/message/user/:id/read/',
        params: { id: current.peer },
        query: { through_message_id: end },
      })
      if (session !== current || response.status !== 200) return
      sync(response.content)
      advanced = through.value >= end
    } catch {
      // The next poll or scroll retries the same monotonic position.
    } finally {
      if (session === current) {
        sending = false
        if (advanced && seen.size) void confirm()
      }
    }
  }

  function visible() {
    const ids = new Set<number>()
    const root = pane.value
    if (!root || obscured()) return ids
    const frame = root.getBoundingClientRect()
    if (frame.width <= 0 || frame.height <= 0) return ids
    const top = Math.max(frame.top, window.visualViewport?.offsetTop ?? 0)
    const bottom = Math.min(frame.bottom, window.visualViewport
      ? window.visualViewport.offsetTop + window.visualViewport.height : window.innerHeight)
    if (bottom <= top) return ids
    let skipped = false
    for (const row of root.querySelectorAll<HTMLElement>('[data-incoming]')) {
      const id = Number(row.dataset.incoming)
      if (id <= through.value || seen.has(id)) continue
      const box = row.getBoundingClientRect()
      if (box.top >= bottom) break
      // Wait until the last line is visible. For text taller than the pane
      // require the end and at least half a pane of the same message.
      const fits = box.height <= bottom - top
      if (box.height > 0 && box.bottom <= bottom + 1 &&
        (fits ? box.top >= top - 1 : box.bottom >= (top + bottom) / 2)) ids.add(id)
      else if (box.top < top && box.bottom < bottom) skipped = true
    }
    missedAbove.value = skipped
    return ids
  }

  function schedule() {
    clearTimeout(timer)
    if (obscured() || !session.peer) return
    const start = visible()
    if (!start.size && !seen.size) return
    timer = setTimeout(() => {
      for (const id of visible()) if (start.has(id)) seen.add(id)
      void confirm()
    }, 400)
  }

  useEventListener(document, 'visibilitychange', schedule)
  useEventListener(window.visualViewport, 'resize', schedule)
  watch(hasOpenModal, schedule, { flush: 'post' })
  // Portal teardown and restoring the underlying page can run in either order.
  // Observe only the pane's ancestors, never the entire document subtree.
  const ancestors = computed(() => {
    const nodes: HTMLElement[] = []
    for (let node = pane.value; node; node = node.parentElement) nodes.push(node)
    return nodes
  })
  useMutationObserver(ancestors, schedule, { attributeFilter: ['inert', 'aria-hidden'] })
  useResizeObserver(pane, schedule)
  onUnmounted(() => reset(0))
  return { through, missedAbove, sync, reset, schedule }
}
