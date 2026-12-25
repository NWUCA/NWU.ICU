import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { loadCourseReviewDraft, loadCourseReviewReplyDraft } from './courseReviewDraft'
import { useCourseReviewDraft } from './useCourseReviewDraft'
import { useCourseReviewReplyDraft } from './useCourseReviewReplyDraft'

const initial = {
  content: '', anonymous: false, rating: 3, semester: null,
  difficulty: 3, grade: 3, homework: 3, reward: 3,
}
const existing = { ...initial, semester: 7, content: '<p>已发布的原文</p>' }
const openEditor = () => {
  const scope = effectScope()
  const draft = scope.run(() => useCourseReviewDraft(1, 42, 119, existing, 'v1'))!
  return { ...draft, close: () => scope.stop() }
}
const stored = () => loadCourseReviewDraft(1, 42, 119)

describe('course review drafts', () => {
  beforeEach(() => { localStorage.clear(); vi.useFakeTimers() })
  afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks() })

  it('does not overwrite a second editor’s saved changes when an untouched editor unloads', () => {
    const first = openEditor()
    const second = openEditor()
    second.content.value = '<p>另一个窗口的草稿</p>'
    second.anonymous.value = true
    second.close()
    const otherDraft = stored()
    expect(otherDraft).toMatchObject({ content: '<p>另一个窗口的草稿</p>', anonymous: true })
    first.persist()
    first.close()
    vi.runAllTimers()
    expect(stored()).toEqual(otherDraft)
  })

  it('does not recreate the old review when another window publishes', () => {
    const first = openEditor()
    const second = openEditor()
    second.rating.value = 4
    vi.advanceTimersByTime(500)
    expect(stored()?.rating).toBe(4)
    second.markPublished()
    second.close()
    first.close()
    vi.runAllTimers()
    expect(stored()).toBeNull()
  })

  it('leaves a change made after submit available when the response arrives', () => {
    const editor = openEditor()
    editor.content.value = '提交的正文'
    editor.preparePublish()
    editor.content.value = '提交后补写'
    expect(editor.markPublished()).toBe(false)
    editor.close()
    expect(stored()?.content).toBe('提交后补写')
  })

  it.each(['clear', 'markPublished'] as const)('preserves a newer draft during %s even with the same timestamp', (action) => {
    const first = openEditor()
    first.rating.value = 4
    first.persist()
    const previous = stored()
    const second = openEditor()
    second.rating.value = 5
    second.persist()
    expect(stored()?.updatedAt).toBe(previous?.updatedAt)
    first[action]()
    first.close()
    second.close()
    vi.runAllTimers()
    expect(stored()?.rating).toBe(5)
  })

  it('rejects a pending autosave that would overwrite a newer draft and keeps the input available', () => {
    const first = openEditor()
    const second = openEditor()
    first.content.value = '本窗口待保存'
    second.content.value = '已保存的新稿'
    second.persist()
    vi.advanceTimersByTime(500)
    expect(first.saveState.value).toBe('failed')
    expect(first.content.value).toBe('本窗口待保存')
    first.close()
    second.close()
    expect(stored()?.content).toBe('已保存的新稿')
  })

  it('removes its own draft when reverting to the published fields', () => {
    const editor = openEditor()
    editor.rating.value = 5
    editor.persist()
    expect(stored()?.rating).toBe(5)
    editor.rating.value = existing.rating
    editor.close()
    vi.runAllTimers()
    expect(stored()).toBeNull()
  })

  it('automatically saves every review field and restores it for the same account and course', () => {
    const scope = effectScope()
    const draft = scope.run(() => useCourseReviewDraft(1, 42, null, initial))!
    draft.content.value = '<p>课程草稿</p>'
    draft.rating.value = 5
    draft.semester.value = 9
    draft.anonymous.value = true
    vi.advanceTimersByTime(500)

    expect(loadCourseReviewDraft(1, 42, null)).toMatchObject({
      content: '<p>课程草稿</p>', rating: 5, semester: 9, anonymous: true,
    })
    expect(loadCourseReviewDraft(2, 42, null)).toBeNull()
    expect(loadCourseReviewDraft(1, 43, null)).toBeNull()
    scope.stop()

    const nextScope = effectScope()
    const restored = nextScope.run(() => useCourseReviewDraft(1, 42, null, initial))!
    expect(restored.content.value).toBe('<p>课程草稿</p>')
    expect(restored.rating.value).toBe(5)
    expect(restored.semester.value).toBe(9)
    nextScope.stop()
  })

  it('does not restore a published review after a pending timer or disposal', () => {
    const scope = effectScope()
    const draft = scope.run(() => useCourseReviewDraft(1, 42, null, initial))!
    draft.content.value = '<p>已经发布</p>'
    draft.markPublished()
    scope.stop()
    vi.runAllTimers()
    expect(loadCourseReviewDraft(1, 42, null)).toBeNull()
  })

  it('keeps reply drafts isolated by account, review and parent and clears published replies', () => {
    const scope = effectScope()
    const draft = scope.run(() => useCourseReviewReplyDraft(1, 119, 2))!
    draft.content.value = '楼中楼草稿'
    vi.advanceTimersByTime(500)
    expect(loadCourseReviewReplyDraft(1, 119, 2)?.content).toBe('楼中楼草稿')
    expect(loadCourseReviewReplyDraft(1, 119, 0)).toBeNull()
    expect(loadCourseReviewReplyDraft(2, 119, 2)).toBeNull()
    draft.markPublished()
    scope.stop()
    vi.runAllTimers()
    expect(loadCourseReviewReplyDraft(1, 119, 2)).toBeNull()
  })
})
