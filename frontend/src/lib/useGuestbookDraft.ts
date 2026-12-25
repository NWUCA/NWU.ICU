import { computed, ref, watch } from 'vue'
import { clearGuestbookDraft, guestbookTextLength, loadGuestbookDraft, saveGuestbookDraft } from './guestbook'
import { useSubmissionDraft } from './useSubmissionDraft'

export function useGuestbookDraft(userId: number, parentId: number | null, board = 'guestbook') {
  const read = () => loadGuestbookDraft(userId, parentId, board)
  const saved = read()
  const title = ref(saved?.title ?? '')
  const content = ref(saved?.content ?? '')
  const anonymous = ref(parentId === null && (saved?.anonymous ?? false))
  const textLength = computed(() => guestbookTextLength(content.value))
  const { changed, ...draft } = useSubmissionDraft(
    saved, read,
    value => value
      ? saveGuestbookDraft(userId, parentId, value, board)
      : clearGuestbookDraft(userId, parentId, board),
    submissionId => textLength.value || title.value.trim() || (board === 'announcements' && /<img\b/i.test(content.value))
      ? { title: title.value, content: content.value, anonymous: anonymous.value, updatedAt: new Date().toISOString(), submissionId }
      : null,
    () => {
      content.value = ''
      title.value = ''
      anonymous.value = false
    },
  )
  watch([title, content, anonymous], changed, { flush: 'sync' })
  return { title, content, anonymous, textLength, ...draft }
}
