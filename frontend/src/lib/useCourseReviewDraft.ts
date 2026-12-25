import { computed, onScopeDispose, ref, watch } from 'vue'
import { reviewPlainText } from './reviewPlainText'
import {
  clearCourseReviewDraft,
  loadCourseReviewDraft,
  saveCourseReviewDraft,
  type CourseReviewDraft,
} from './courseReviewDraft'

type ReviewDraftBase = Omit<CourseReviewDraft, 'updatedAt' | 'baseVersion'>

export function useCourseReviewDraft(
  userId: number,
  courseId: number,
  reviewId: number | null,
  initial: ReviewDraftBase,
  version?: string,
) {
  const saved = loadCourseReviewDraft(userId, courseId, reviewId)
  // Restore older drafts for copying, without silently rebasing them on a later edit.
  const staleDraft = ref(!!saved && reviewId !== null && saved.baseVersion !== version)
  let stored = saved
  const base = { ...initial }
  const baseSemester = ref(initial.semester)
  const content = ref(saved?.content ?? initial.content)
  const anonymous = ref(saved?.anonymous ?? initial.anonymous)
  const rating = ref(saved?.rating ?? initial.rating)
  const semester = ref(saved ? saved.semester : initial.semester)
  const difficulty = ref(saved?.difficulty ?? initial.difficulty)
  const grade = ref(saved?.grade ?? initial.grade)
  const homework = ref(saved?.homework ?? initial.homework)
  const reward = ref(saved?.reward ?? initial.reward)
  const saveState = ref<'empty' | 'pending' | 'saved' | 'failed'>(saved ? 'saved' : 'empty')
  let timer: ReturnType<typeof setTimeout> | undefined
  let completed = false
  let submitted: CourseReviewDraft | null | undefined
  let initializing = false

  const isDirty = computed(() => content.value !== base.content
    || anonymous.value !== base.anonymous
    || rating.value !== base.rating
    || semester.value !== baseSemester.value
    || difficulty.value !== base.difficulty
    || homework.value !== base.homework
    || grade.value !== base.grade
    || reward.value !== base.reward)

  // Resolving missing or default terms after loading the options isn't a user edit.
  const initializeSemester = (normalize: (term: number | null) => number | null) => {
    baseSemester.value = normalize(baseSemester.value)
    const selected = normalize(semester.value)
    initializing = true
    semester.value = selected
    initializing = false
  }

  const clearStored = () => {
    clearTimeout(timer)
    const ok = !stored || clearCourseReviewDraft(userId, courseId, reviewId, stored)
    if (ok) stored = null
    saveState.value = ok ? 'empty' : 'failed'
    return ok
  }

  const hasDraftContent = computed(() => !!reviewPlainText(content.value).trim())
  const persist = () => {
    clearTimeout(timer)
    if (completed || saveState.value === 'empty' || saveState.value === 'saved') return true
    if (!isDirty.value || !hasDraftContent.value) return clearStored()
    const next = {
      content: content.value,
      anonymous: anonymous.value,
      rating: rating.value,
      semester: semester.value,
      difficulty: difficulty.value,
      grade: grade.value,
      homework: homework.value,
      reward: reward.value,
      baseVersion: staleDraft.value ? saved?.baseVersion : version,
      updatedAt: new Date().toISOString(),
    }
    const ok = saveCourseReviewDraft(userId, courseId, reviewId, next, stored)
    if (ok) stored = next
    saveState.value = ok ? 'saved' : 'failed'
    return ok
  }

  watch([content, anonymous, rating, semester, difficulty, grade, homework, reward], () => {
    if (completed || initializing) return
    clearTimeout(timer)
    saveState.value = 'pending'
    timer = setTimeout(persist, 500)
  }, { flush: 'sync' })

  const clear = () => {
    staleDraft.value = false
    content.value = base.content
    anonymous.value = base.anonymous
    rating.value = base.rating
    semester.value = baseSemester.value
    difficulty.value = base.difficulty
    grade.value = base.grade
    homework.value = base.homework
    reward.value = base.reward
    return clearStored()
  }

  const preparePublish = () => {
    persist()
    submitted = stored
  }
  const markPublished = () => {
    if (submitted !== undefined && (stored !== submitted || saveState.value === 'pending')) {
      persist()
      return false
    }
    completed = true
    return clearStored()
  }

  onScopeDispose(persist)
  return {
    content, anonymous, rating, semester, difficulty, grade, homework, reward,
    saveState, staleDraft, isDirty, hasDraftContent, initializeSemester, persist, clear, preparePublish, markPublished,
  }
}
