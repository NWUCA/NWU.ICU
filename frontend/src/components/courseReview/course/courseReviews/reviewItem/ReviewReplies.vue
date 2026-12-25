<template>
  <section v-show="expanded" :id="`review-replies-${review.id}`" ref="replySection" class="mt-4 min-w-0" aria-label="评价回复">
    <div class="mb-3 flex flex-wrap items-center justify-between gap-2">
      <div class="flex items-center gap-3">
        <h3 class="text-sm font-semibold text-zinc-900">回复 <span class="ml-1 text-xs font-normal text-zinc-500">{{ review.reply_count }}</span></h3>
        <button v-if="!review.is_deleted" type="button" class="rounded-sm text-xs text-zinc-600 underline-offset-4 hover:text-zinc-950 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" :aria-expanded="replyTarget === 0" @click="toggleReply(0)">
          {{ replyTarget === 0 ? '取消回复' : '回复评价' }}
        </button>
      </div>
      <button v-if="thread.roots.length > 1 && nextCursor === null" type="button" class="rounded-sm text-xs text-zinc-500 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" @click="reverseReplies = !reverseReplies">
        {{ reverseReplies ? '最新回复' : '最早回复' }}
      </button>
    </div>
    <div v-if="linkStatus" ref="linkNotice" role="status" class="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-md bg-zinc-50 px-3 py-2 text-sm text-zinc-700">
      <span>{{ linkStatus }}</span>
      <button v-if="!locating" type="button" class="min-h-9 rounded px-2 font-medium underline underline-offset-4 hover:text-zinc-950 focus-visible:ring-2 focus-visible:ring-zinc-400" @click="retryAttempt++">
        重试定位
      </button>
    </div>
    <ReviewReplyInput v-if="isLoggedIn && userInfo && !review.is_deleted && replyTarget === 0" :review="review" :reply-to="0" :user-id="userInfo.id" class="mb-4"
      @close="replyTarget = null" @reply-submitted="onReplySubmitted" />
    <div :id="`review-reply-list-${review.id}`" class="space-y-3">
      <ReviewReplyThreadNode v-for="node in thread.roots" :key="node.reply.id" :node="node" :review="review"
        :depth="0" :collapsed-ids="collapsedIds" :reply-target="replyTarget" :user-id="isLoggedIn ? userInfo?.id : undefined"
        :deleting-ids="deletingIds" :visible-ids="visibleIds" @toggle-collapse="toggleCollapse" @reply="toggleReply" @delete="handleDeleteReply"
        @close="replyTarget = null" @reply-submitted="onReplySubmitted" />
    </div>
    <button v-if="hasMoreLoadedReplies" type="button" class="mt-3 inline-flex min-h-9 items-center rounded-md px-2 text-xs font-medium text-zinc-600 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2" :aria-expanded="showAllReplies" :aria-controls="`review-reply-list-${review.id}`" @click="showAllReplies = !showAllReplies">
      {{ showAllReplies ? '收起多余回复' : `展开更多回复（另 ${thread.byId.size - visibleReplyLimit} 条）` }}
    </button>
    <button v-if="nextCursor !== null && (showAllReplies || !hasMoreLoadedReplies)" type="button" class="mt-3 inline-flex min-h-9 items-center rounded-md border border-zinc-200 bg-white px-3 text-xs font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:opacity-50" :disabled="loadingMore" @click="loadMoreReplies">
      {{ loadingMore ? '加载中…' : `加载更多（已显示 ${review.reply.length}/${review.reply_count}）` }}
    </button>
  </section>
</template>

<script setup lang="ts">
import { computed, nextTick, ref, useTemplateRef, watch } from 'vue'
import { useRoute } from 'vue-router'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import { useUser } from '@/lib/useUser'
import { api } from '@/lib/requests'
import { buildReviewReplyThread } from '@/lib/reviewReplyThread'
import { scrollToReviewTarget } from '@/lib/focusCourseReviewTarget'
import type { Review } from '@/types/courseReview'
import type { APIPostReply, APIGetReply } from '@/types/api/courseReview/reply'
import ReviewReplyInput from './ReviewReplyInput.vue'
import ReviewReplyThreadNode from './ReviewReplyThreadNode.vue'

const { review, loading } = defineProps<{ review: Review; loading?: boolean }>()
const expanded = defineModel<boolean>('expanded', { default: false })
const emit = defineEmits<{ (e: 'replyDeleted', reviewId: number, replyId: number): void }>()
const { userInfo, isLoggedIn } = useUser()
const message = useShadcnToast()
const dialog = useShadcnDialog()
const route = useRoute()
const replySection = useTemplateRef('replySection')
const replyTarget = ref<number | null>(null)
const collapsedIds = ref(new Set<number>())
const deletingIds = ref(new Set<number>())
const reverseReplies = ref(false)
const nextCursor = ref<number | null>(review.reply_next_cursor)
const loadingMore = ref(false)
const thread = computed(() => buildReviewReplyThread(review.reply, reverseReplies.value))
const visibleReplyLimit = 5
const showAllReplies = ref(false)
const hasMoreLoadedReplies = computed(() => thread.value.byId.size > visibleReplyLimit)
const visibleIds = computed(() => {
  if (showAllReplies.value) return undefined
  const ids = new Set<number>()
  const pending = [...thread.value.roots].reverse()
  while (pending.length && ids.size < visibleReplyLimit) {
    const node = pending.pop()!
    ids.add(node.reply.id)
    pending.push(...[...node.children].reverse())
  }
  return ids
})

const mergePage = (page: APIGetReply['response']) => {
  const byId = new Map(review.reply.map(item => [item.id, item]))
  for (const item of page.results) {
    // A delayed page must not restore a reply locally deleted in the meantime.
    if (!byId.get(item.id)?.is_deleted) byId.set(item.id, item)
  }
  review.reply = [...byId.values()]
  review.reply_count = Math.max(review.reply_count, page.count, byId.size)
}
const loadReplies = (query: APIGetReply['query']) => api.get({
  url: '/api/assessment/reply/:id/',
  params: { id: review.id },
  query,
})
const loadMoreReplies = async () => {
  if (nextCursor.value === null || loadingMore.value) return
  loadingMore.value = true
  showAllReplies.value = true
  try {
    const { status, content } = await loadReplies({ after: nextCursor.value })
    if (status !== 200) throw new Error('加载回复失败')
    mergePage(content)
    nextCursor.value = content.next_cursor
  } catch {
    message.error('加载更多回复失败，请稍后重试')
  } finally {
    loadingMore.value = false
  }
}

const requireLogin = () => {
  if (isLoggedIn.value && userInfo.value) return true
  message.error('请先登录后再回复')
  return false
}
const startReply = () => {
  if (review.is_deleted || !requireLogin()) return
  expanded.value = true
  replyTarget.value = 0
}
const toggleReply = (id: number) => {
  if ((id === 0 && review.is_deleted) || !requireLogin()) return
  replyTarget.value = replyTarget.value === id ? null : id
  if (replyTarget.value !== null && id !== 0 && visibleIds.value && !visibleIds.value.has(id)) showAllReplies.value = true
}
defineExpose({ startReply })
const toggleCollapse = (id: number) => {
  if (collapsedIds.value.has(id)) collapsedIds.value.delete(id)
  else collapsedIds.value.add(id)
}

const handleDeleteReply = async (id: number) => {
  if (deletingIds.value.has(id)) return
  deletingIds.value.add(id)
  try {
    if (!(await dialog.confirm({
      title: '删除回复',
      description: '删除后将保留“回复已删除”的占位，下级回复不会被删除。确定删除吗？',
      confirmText: '删除回复',
      destructive: true,
    }))) return
    const response = await api.delete({ url: '/api/assessment/reply/', query: { reply_id: id, review_id: review.id } })
    if (response.status !== 200) throw new Error('删除回复失败')
    const reply = review.reply.find((item) => item.id === id)
    if (reply) { reply.is_deleted = true; reply.content = '回复已删除' }
    if (replyTarget.value === id) replyTarget.value = null
    message.success('回复已成功删除')
    emit('replyDeleted', review.id, id)
  } catch {
    message.error('删除回复失败，请稍后重试')
  } finally { deletingIds.value.delete(id) }
}

const onReplySubmitted = (content: string, parent: number, reply: APIPostReply['response']) => {
  replyTarget.value = null
  const { reply_id: id, floor_number, created_time } = reply
  if (!userInfo.value || thread.value.byId.has(id)) return
  if (nextCursor.value === null && floor_number > review.reply.length + 1) {
    // Another author posted after the last complete page we loaded.
    nextCursor.value = review.reply.reduce((last, item) => Math.max(last, item.id), 0)
  }
  review.reply.push({
    id, parent, content, created_time, floor_number,
    created_by: {
      id: userInfo.value.id,
      name: userInfo.value.nickname ?? userInfo.value.username,
      avatar: userInfo.value.avatar,
      uuid: userInfo.value.uuid,
      has_avatar: userInfo.value.has_avatar,
    },
    like: { like: 0, dislike: 0, user_option: 0 },
    is_deleted: false,
  })
  review.reply_count = Math.max(review.reply_count, floor_number)
  if (visibleIds.value && !visibleIds.value.has(id)) showAllReplies.value = true
  let ancestor: number | undefined = parent
  while (ancestor !== undefined) {
    collapsedIds.value.delete(ancestor)
    ancestor = thread.value.parents.get(ancestor)
  }
}

// While a new course query is in flight the visible replies still belong to the old page.
const linkedReplyId = computed(() => loading ? null : Number(/^#reply-(\d+)$/.exec(route.hash)?.[1]) || null)
const retryAttempt = ref(0)
const locating = ref(false)
const linkStatus = ref('')
const linkNotice = useTemplateRef('linkNotice')
watch([linkedReplyId, () => review.focus_reply_id, retryAttempt], async ([id, target], _, onCleanup) => {
  linkStatus.value = ''
  locating.value = false
  if (!id) return
  let canceled = false
  let stopFocusAnimation: (() => void) | undefined
  const stale = () => canceled || linkedReplyId.value !== id
  const startedAtTop = window.scrollY === 0
  const showFailure = (status: string) => {
    if (stale()) return
    linkStatus.value = status
    // A notification may point several screens down. Reveal the retry action
    // on initial navigation, but don't interrupt reading or editing.
    void nextTick(() => {
      const notice = linkNotice.value
      if (!notice || stale() || !expanded.value || !startedAtTop || window.scrollY !== 0 ||
        document.activeElement?.matches('input, textarea, [contenteditable="true"]')) return
      if (notice.getBoundingClientRect().bottom > window.innerHeight) notice.scrollIntoView({ block: 'center' })
    })
  }
  onCleanup(() => {
    canceled = true
    stopFocusAnimation?.()
  })
  if (!thread.value.byId.has(id)) {
    if (target !== id) return
    expanded.value = true
    locating.value = true
    linkStatus.value = '正在定位回复…'
    try {
      const { status, content } = await loadReplies({ target: id })
      if (stale()) return
      if (status === 404 || (status === 200 && !content.results.some(reply => reply.id === id))) {
        showFailure('找不到这条回复，链接可能已失效。')
        return
      }
      if (status !== 200) throw new Error('加载回复失败')
      if (!expanded.value) {
        linkStatus.value = '已暂停定位回复。'
        return
      }
      mergePage(content)
      // Inserting an early branch can push a visible reply (and its draft) past the preview limit.
      if (hasMoreLoadedReplies.value) showAllReplies.value = true
    } catch {
      showFailure('暂时没能定位这条回复。')
      return
    } finally {
      if (!stale()) locating.value = false
    }
  }
  linkStatus.value = ''
  expanded.value = true
  if (visibleIds.value && !visibleIds.value.has(id)) showAllReplies.value = true
  let ancestor: number | undefined = id
  while (ancestor !== undefined) {
    collapsedIds.value.delete(ancestor)
    ancestor = thread.value.parents.get(ancestor)
  }
  await nextTick()
  if (stale() || !expanded.value) return
  const element = replySection.value?.querySelector<HTMLElement>(`[data-reply-card="${id}"]`)
  if (element) stopFocusAnimation = scrollToReviewTarget(element)
  else showFailure('暂时没能定位这条回复。')
}, { immediate: true, flush: 'post' })
</script>
