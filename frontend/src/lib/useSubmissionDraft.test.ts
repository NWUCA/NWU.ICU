import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { useCourseReviewReplyDraft } from './useCourseReviewReplyDraft'
import { useGuestbookDraft } from './useGuestbookDraft'

const factories = {
  guestbook: () => useGuestbookDraft(7, null),
  guestbookReply: () => useGuestbookDraft(7, 1),
  courseReply: () => useCourseReviewReplyDraft(7, 2, 0),
}
for (const [name, create] of Object.entries(factories)) {
  describe(name, () => {
    beforeEach(() => { localStorage.clear(); vi.useFakeTimers() })
    afterEach(() => { vi.useRealTimers() })
    const open = () => {
      const scope = effectScope()
      return { ...scope.run(create)!, close: () => scope.stop() }
    }

    it('shares a legacy draft submission ID and blocks a stale editor after publication', () => {
      const seed = open()
      seed.content.value = '升级前的内容'
      seed.close()
      const key = localStorage.key(0)!
      const legacy = JSON.parse(localStorage.getItem(key)!)
      delete legacy.submissionId
      localStorage.setItem(key, JSON.stringify(legacy))

      const first = open()
      const other = open()
      expect(first.submissionId.value).toBe(other.submissionId.value)
      expect(JSON.parse(localStorage.getItem(key)!)).toEqual({ ...legacy, submissionId: first.submissionId.value })
      expect(first.prepareSubmission()).toBe(true)
      expect(other.prepareSubmission()).toBe(true)
      first.markPublished()
      expect(other.prepareSubmission()).toBe(false)
      expect(other.content.value).toBe('升级前的内容')
      other.content.value = '另一条新内容'
      expect(other.prepareSubmission()).toBe(true)
      expect(other.submissionId.value).not.toBe(first.submissionId.value)
      first.close()
      other.close()
      expect(localStorage.getItem(key)).toBeNull()
    })

    it('keeps a newer draft when an older blank editor closes', () => {
      const blank = open()
      const current = open()
      current.content.value = '另一个窗口'
      current.close()
      blank.persist()
      blank.close()
      const recovered = open()
      expect(recovered.content.value).toBe('另一个窗口')
      expect(recovered.submissionId.value).toBe(current.submissionId.value)
      recovered.content.value = '新的发送'
      expect(recovered.submissionId.value).not.toBe(current.submissionId.value)
      recovered.close()
    })

    it.each(['clear', 'edit', 'publish'])('protects a newer draft against a stale %s', action => {
      const first = open()
      first.content.value = '旧草稿'
      first.persist(true)
      const other = open()
      other.content.value = '保留这份草稿'
      other.close()
      if (action === 'clear') first.clear()
      if (action === 'edit') first.content.value = '迟到的更新'
      if (action === 'publish') first.markPublished()
      first.close()
      vi.runAllTimers()
      const recovered = open()
      expect(recovered.content.value).toBe('保留这份草稿')
      recovered.close()
    })
  })
}
