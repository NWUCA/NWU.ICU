import type { MonitorEvent } from '@/types/api/monitorEvents'
import { isManagementPath } from './managementRoute'
import { api } from './requests'

const channel = 'events'

function openStore() {
  return new Promise<IDBDatabase>((resolve, reject) => {
    const request = indexedDB.open('nwu-frontend-monitoring', 1)
    request.onupgradeneeded = () => request.result.createObjectStore(channel)
    request.onsuccess = () => resolve(request.result)
    request.onerror = reject
  })
}

export function monitoringQueue() {
  let database: Promise<IDBDatabase> | undefined
  let memory: MonitorEvent[] | undefined
  // A short, atomic read/modify/write keeps the bound across tabs. Never hold
  // the transaction open during fetch or delete events appended mid-flight.
  async function update(add?: MonitorEvent, sent: MonitorEvent[] = []) {
    function change(events: MonitorEvent[] = []) {
      const cutoff = Date.now() - 86_400_000
      const kept = events.filter(e => e.at > cutoff && !sent.some(s => s.id === e.id))
      if (add) kept.push(add)
      return kept.slice(-60)
    }
    if (!memory) {
      try {
        const db = await (database ??= openStore())
        return await new Promise<MonitorEvent[]>((resolve, reject) => {
          const tx = db.transaction(channel, 'readwrite')
          const store = tx.objectStore(channel)
          const read = store.get(0)
          let next: MonitorEvent[]
          read.onsuccess = () => {
            next = change(read.result)
            if (add || next.length !== (read.result?.length ?? 0)) store.put(next, 0)
          }
          tx.onabort = reject
          tx.oncomplete = () => resolve(next)
        })
      } catch {
        // Storage may be disabled or full. Keep bounded retries in this tab.
        memory ??= []
      }
    }
    return memory = change(memory)
  }

  let timer: number | undefined
  let busy = false
  let stopped = false
  let backoff = 10
  function schedule(delay = 5) {
    if (!stopped && timer === undefined) timer = window.setTimeout(flush, delay * 1000)
  }

  async function flush() {
    timer = undefined
    if (busy || !navigator.onLine || isManagementPath(location.pathname)) return
    busy = true
    try {
      const events = (await update()).slice(0, 20)
      if (!events.length || stopped || isManagementPath(location.pathname)) return
      const { status, content, retryAfter } = await api.post({
        url: '/api/monitoring/', query: { events }, background: true,
        options: { referrerPolicy: 'origin', credentials: 'same-origin', redirect: 'error', keepalive: true },
      })
      // A proxy can return HTML with a 200. Retry unconfirmed events with the
      // same UUIDs. The server counts only new rows, so zero is a valid ack.
      const accepted = content?.accepted
      const acknowledged = status >= 200 && status < 300
        && Number.isInteger(accepted) && accepted >= 0 && accepted <= events.length
      if (acknowledged || [400, 413, 422].includes(status)) {
        backoff = 10
        if ((await update(undefined, events)).length) schedule()
        return
      }
      backoff = Math.max(backoff, retryAfter ?? 0)
    } catch { /* Keep failed batches for a later attempt. */ }
    finally { busy = false }
    window.clearTimeout(timer)
    timer = undefined
    schedule(Math.min(backoff, 86_400))
    backoff = Math.min(backoff * 2, 300)
  }

  const reconnect = () => schedule(0)
  window.addEventListener('online', reconnect)
  schedule()
  return {
    push(event: MonitorEvent) {
      return update(event).then(() => schedule()).catch(() => {})
    },
    stop() {
      stopped = true
      window.clearTimeout(timer)
      window.removeEventListener('online', reconnect)
      void database?.then(db => db.close()).catch(() => {})
    },
  }
}
