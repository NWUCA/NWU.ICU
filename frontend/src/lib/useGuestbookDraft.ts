import { computed, ref, watch } from 'vue'
import { clearGuestbookDraft, guestbookTextLength, loadGuestbookDraft, saveGuestbookDraft } from './guestbook'
import { useSubmissionDraft } from './useSubmissionDraft'

export function useGuestbookDraft(userId: number, parentId: number | null, board = 'guestbook', canReplyAnonymously = false) {
  const read = () => loadGuestbookDraft(userId, parentId, board)
  let saved = read()
  const defaultAnonymous = parentId !== null && board === 'guestbook' && canReplyAnonymously
  // Older reply drafts always stored anonymous=false. That was not consent
  // to sign a reply on an anonymous thread. Preserve their retry ID.
  if (defaultAnonymous && saved && !saved.anonymous && !saved.publicReply) {
    const upgraded = { ...saved, anonymous: true }
    if (saveGuestbookDraft(userId, parentId, upgraded, board)) saved = upgraded
  }
  const title = ref(saved?.title ?? '')
  const content = ref(saved?.content ?? '')
  const anonymous = ref(board === 'guestbook' && (saved?.anonymous || (defaultAnonymous && !saved?.publicReply)))
  const textLength = computed(() => guestbookTextLength(content.value))
  const { changed, ...draft } = useSubmissionDraft(
    saved, read,
    value => value
      ? saveGuestbookDraft(userId, parentId, value, board)
      : clearGuestbookDraft(userId, parentId, board),
    submissionId => textLength.value || title.value.trim() || (board === 'announcements' && /<img\b/i.test(content.value))
      ? {
          title: title.value, content: content.value, anonymous: anonymous.value, updatedAt: new Date().toISOString(), submissionId,
          ...(defaultAnonymous && !anonymous.value && { publicReply: true as const }),
        }
      : null,
    () => {
      content.value = ''
      title.value = ''
      anonymous.value = defaultAnonymous
    },
  )
  watch([title, content, anonymous], changed, { flush: 'sync' })
  return { title, content, anonymous, textLength, ...draft }
}
