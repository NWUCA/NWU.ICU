import { ref, watch } from 'vue'
import { clearCourseReviewReplyDraft, loadCourseReviewReplyDraft, saveCourseReviewReplyDraft } from './courseReviewDraft'
import { useSubmissionDraft } from './useSubmissionDraft'

export function useCourseReviewReplyDraft(userId: number, reviewId: number, parentId: number) {
  const read = () => loadCourseReviewReplyDraft(userId, reviewId, parentId)
  const saved = read()
  const content = ref(saved?.content ?? '')
  const { changed, ...draft } = useSubmissionDraft(
    saved, read,
    value => value
      ? saveCourseReviewReplyDraft(userId, reviewId, parentId, value)
      : clearCourseReviewReplyDraft(userId, reviewId, parentId),
    submissionId => content.value.trim()
      ? { content: content.value, updatedAt: new Date().toISOString(), submissionId }
      : null,
    () => { content.value = '' },
  )
  watch(content, changed, { flush: 'sync' })
  return { content, ...draft }
}
