import { onScopeDispose, ref } from 'vue'

type SubmissionDraft = { submissionId?: string; updatedAt: string }

// The guestbook and course replies share the same lifecycle. Only the editor
// holding the last saved version may replace or clear the shared storage key.
export function useSubmissionDraft<T extends SubmissionDraft>(
  initial: T | null,
  read: () => T | null,
  write: (draft: T | null) => boolean,
  snapshot: (submissionId: string) => T | null,
  reset: () => void,
) {
  let expected = initial
  let dirty = false
  let completed = false
  let timer: ReturnType<typeof setTimeout> | undefined
  const submissionId = ref(initial?.submissionId ?? crypto.randomUUID())
  const saveState = ref<'empty' | 'pending' | 'saved' | 'failed'>(initial ? 'saved' : 'empty')
  const unchanged = () => JSON.stringify(read()) === JSON.stringify(expected)

  // Older saved drafts predate submission IDs. Share one ID as soon as the
  // first editor opens, preserving the original content and saved timestamp.
  if (expected && !expected.submissionId && unchanged()) {
    const upgraded = { ...expected, submissionId: submissionId.value }
    if (write(upgraded)) expected = upgraded
  }

  const persist = (submitting = false) => {
    clearTimeout(timer)
    if (completed) return true
    if (!unchanged()) {
      if (dirty || expected) saveState.value = 'failed'
      return !dirty && !expected
    }
    if (!dirty && !(submitting && expected && !expected.submissionId)) return true
    const draft = snapshot(submissionId.value)
    if (!write(draft)) {
      saveState.value = 'failed'
      return false
    }
    expected = draft
    dirty = false
    saveState.value = draft ? 'saved' : 'empty'
    return true
  }
  // Never send an untouched draft that disappeared or was replaced in another
  // tab. A freshly typed message can still be sent when storage is unavailable.
  const prepareSubmission = () => persist(true) || dirty
  const changed = () => {
    if (completed) return
    dirty = true
    submissionId.value = crypto.randomUUID()
    saveState.value = 'pending'
    clearTimeout(timer)
    timer = setTimeout(persist, 500)
  }
  const clear = () => {
    reset()
    return persist()
  }
  const markPublished = () => {
    completed = true
    clearTimeout(timer)
    reset()
    // Another tab's draft is unrelated to the submission that just finished.
    const cleared = !expected || !unchanged() || write(null)
    saveState.value = cleared ? 'empty' : 'failed'
    return cleared
  }
  onScopeDispose(() => { if (dirty) persist() })
  return { submissionId, saveState, changed, persist, prepareSubmission, clear, markPublished }
}
