import type { ReviewDataBase } from '@/types/courseReview'

export type CourseReviewDraft = Omit<ReviewDataBase, 'course' | 'semester'> & {
  semester: number | null
  baseVersion?: string
  updatedAt: string
}

export type CourseReviewReplyDraft = {
  content: string
  updatedAt: string
  submissionId?: string
}

const reviewPrefix = (userId: number, courseId: number) => `course-review:draft:v1:${userId}:${courseId}:`
const reviewKey = (userId: number, courseId: number, reviewId: number | null) =>
  reviewPrefix(userId, courseId) + (reviewId ?? 'new')

const replyKey = (userId: number, reviewId: number, parentId: number) =>
  `course-review-reply:draft:v1:${userId}:${reviewId}:${parentId}`

const isRating = (value: unknown): value is number =>
  typeof value === 'number' && Number.isInteger(value) && value >= 1 && value <= 5
const isSemester = (value: unknown): value is number | null =>
  value === null || (typeof value === 'number' && Number.isInteger(value) && value > 0)

export const loadCourseReviewDraft = (userId: number, courseId: number, reviewId: number | null): CourseReviewDraft | null => {
  try {
    const stored = localStorage.getItem(reviewKey(userId, courseId, reviewId))
    const value: unknown = stored ? JSON.parse(stored) : null
    if (!value || typeof value !== 'object'
      || !('content' in value) || typeof value.content !== 'string'
      || !('anonymous' in value) || typeof value.anonymous !== 'boolean'
      || !('rating' in value) || !isRating(value.rating)
      || !('difficulty' in value) || !isRating(value.difficulty)
      || !('grade' in value) || !isRating(value.grade)
      || !('homework' in value) || !isRating(value.homework)
      || !('reward' in value) || !isRating(value.reward)
      || !('semester' in value) || !isSemester(value.semester)
      || !('updatedAt' in value) || typeof value.updatedAt !== 'string') return null
    return value as CourseReviewDraft
  } catch {
    return null
  }
}

// A review can be deleted and re-created in a different tab. Expose its old
// drafts separately, never as defaults for the replacement review.
export const otherReviewDrafts = (userId: number, courseId: number, current: number | null) => {
  const drafts: { reviewId: number | null; draft: CourseReviewDraft }[] = []
  const prefix = reviewPrefix(userId, courseId)
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const key = localStorage.key(i)
      if (!key?.startsWith(prefix)) continue
      const suffix = key.slice(prefix.length)
      const reviewId = suffix === 'new' ? null : Number(suffix)
      if (current === reviewId || (reviewId !== null && (!Number.isSafeInteger(reviewId) || reviewId < 1))) continue
      const draft = loadCourseReviewDraft(userId, courseId, reviewId)
      if (draft) drafts.push({ reviewId, draft })
    }
  } catch {
    // Browser storage can be unavailable in private browsing.
  }
  return drafts
}

export const saveCourseReviewDraft = (
  userId: number, courseId: number, reviewId: number | null, draft: CourseReviewDraft,
  expected: CourseReviewDraft | null = null,
) => {
  try {
    const key = reviewKey(userId, courseId, reviewId)
    if (localStorage.getItem(key) !== (expected ? JSON.stringify(expected) : null)) return false
    localStorage.setItem(key, JSON.stringify(draft))
    return true
  } catch {
    return false
  }
}

export const clearCourseReviewDraft = (
  userId: number, courseId: number, reviewId: number | null, expected: CourseReviewDraft,
) => {
  try {
    const key = reviewKey(userId, courseId, reviewId)
    // Another tab may have updated the same draft while this editor was open.
    if (localStorage.getItem(key) === JSON.stringify(expected)) localStorage.removeItem(key)
    return true
  } catch {
    return false
  }
}

export const loadCourseReviewReplyDraft = (userId: number, reviewId: number, parentId: number): CourseReviewReplyDraft | null => {
  try {
    const stored = localStorage.getItem(replyKey(userId, reviewId, parentId))
    const value: unknown = stored ? JSON.parse(stored) : null
    if (!value || typeof value !== 'object'
      || !('content' in value) || typeof value.content !== 'string'
      || !('updatedAt' in value) || typeof value.updatedAt !== 'string') return null
    const draft = value as CourseReviewReplyDraft
    if (typeof draft.submissionId !== 'string' || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(draft.submissionId)) {
      delete draft.submissionId
    }
    return draft
  } catch {
    return null
  }
}

export const saveCourseReviewReplyDraft = (userId: number, reviewId: number, parentId: number, draft: CourseReviewReplyDraft) => {
  try {
    localStorage.setItem(replyKey(userId, reviewId, parentId), JSON.stringify(draft))
    return true
  } catch {
    return false
  }
}

export const clearCourseReviewReplyDraft = (userId: number, reviewId: number, parentId: number) => {
  try {
    localStorage.removeItem(replyKey(userId, reviewId, parentId))
    return true
  } catch {
    return false
  }
}
