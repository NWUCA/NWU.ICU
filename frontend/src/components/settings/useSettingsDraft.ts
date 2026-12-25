import { computed, inject, onBeforeUnmount, shallowReactive, type Ref } from 'vue'
import { matchedRouteKey, onBeforeRouteLeave } from 'vue-router'
import { useShadcnDialog } from '@/lib/useShadcnDialog'

export function warnUnsavedSettings(dirty: Readonly<Ref<boolean>>, busy: Readonly<Ref<boolean>>) {
  const dialog = useShadcnDialog()
  let pending: Promise<boolean> | undefined
  if (inject(matchedRouteKey, undefined)?.value) {
    onBeforeRouteLeave(() => {
      if (!dirty.value) return true
      if (busy.value) return false
      pending ??= dialog.confirm({
        title: '放弃未保存的更改？',
        description: '离开后，这次修改将丢失。',
        confirmText: '放弃并离开',
        cancelText: '继续编辑',
        destructive: true,
      }).finally(() => { pending = undefined })
      return pending
    })
  }
  const warn = (event: BeforeUnloadEvent) => {
    if (!dirty.value) return
    event.preventDefault()
    event.returnValue = true
  }
  window.addEventListener('beforeunload', warn)
  onBeforeUnmount(() => window.removeEventListener('beforeunload', warn))
}

export function useSettingsDraft<T extends Record<string, string | number>>(initial: T, busy: Readonly<Ref<boolean>>) {
  const draft = shallowReactive({ ...initial })
  const saved = shallowReactive({ ...initial })
  const keys = Object.keys(initial) as (keyof T)[]
  const changed = (key: keyof T) => draft[key] !== saved[key]
  const dirty = computed(() => keys.some(changed))
  const conflicts = shallowReactive(new Set<keyof T>())
  const hasConflict = computed(() => keys.some(key => conflicts.has(key) && changed(key)))
  warnUnsavedSettings(dirty, busy)

  // Merge fields independently. A refresh can arrive after the user starts
  // editing, including while another field (such as the avatar) is saving.
  function sync(current: T, justSaved = false) {
    for (const key of keys) {
      if (justSaved || !changed(key)) draft[key] = current[key]
      if (draft[key] === current[key]) conflicts.delete(key)
      else if (current[key] !== saved[key]) conflicts.add(key)
      saved[key] = current[key]
    }
  }
  function resolve(key: keyof T, keepDraft: boolean) {
    if (!keepDraft) draft[key] = saved[key]
    conflicts.delete(key)
  }
  return { draft, saved, dirty, changed, conflicts, hasConflict, sync, resolve }
}
