import { ref, readonly } from 'vue'

// Capture the page's account, never a mutable cookie shared by other tabs.
// Replacing the controller also invalidates old retries after A → B → A.
const ready = ref(false)
const revision = ref(0)
const signedOut = ref(0)
export const identityReady = readonly(ready)
export const identityRevision = readonly(revision)
export const signedOutRevision = readonly(signedOut)

let current = { userId: 0, controller: new AbortController() }

export function setRequestIdentity(userId: number) {
  if (!ready.value) {
    current.userId = userId
    ready.value = true
    return
  }
  if (current.userId === userId) return
  const previous = current
  current = { userId, controller: new AbortController() }
  if (previous.userId) signedOut.value += 1
  revision.value += 1
  previous.controller.abort()
}

export function requestIdentity() {
  return { userId: current.userId, signal: current.controller.signal }
}
