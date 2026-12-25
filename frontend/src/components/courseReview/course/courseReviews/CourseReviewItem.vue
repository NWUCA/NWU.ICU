<template>
  <article class="min-w-0 rounded-xl border border-zinc-200 bg-white p-4 shadow-sm sm:p-5">
    <div :id="`review-${review.id}`" ref="courseReviewItem" class="scroll-mt-20" @refocus-review="focusReview">
      <div v-if="review.is_deleted" class="mb-4 flex items-center gap-3 text-zinc-500">
        <div class="flex h-10 w-10 shrink-0 items-center justify-center rounded-full border border-zinc-200 bg-zinc-100" aria-hidden="true">×</div>
        <span class="font-medium">内容已被删除</span>
      </div>
      <ReviewHeader
        v-else
        :review="review"
        :is-author="isAuthor"
      />
      <ReviewContent v-if="!review.is_deleted" :review="review" />
      <ReviewBottom
        v-if="!review.is_deleted || review.reply_count > 0"
        :review="review"
        :is-author="isAuthor"
        :reply-expanded="repliesExpanded"
        @toggle-replies="toggleReplies"
        @review-edit="handleEdit"
        @reload="emit('reload')"
        @review-delete="handleDeleteReview"
      />
    </div>
    <ReviewReplies ref="reviewReplies" v-model:expanded="repliesExpanded" :review="review" :loading="loading" @reply-deleted="handleReplyDeleted" />
  </article>
</template>

<script lang="ts" setup>
import { Review } from '@/types/courseReview'
import {
  onMounted,
  onUnmounted,
  computed,
  useTemplateRef,
  nextTick,
  ref,
} from 'vue'
import { useRoute } from 'vue-router'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { useShadcnDialog } from '@/lib/useShadcnDialog'
import { useUser } from '@/lib/useUser'
import { api } from '@/lib/requests'
import { scrollToReviewTarget } from '@/lib/focusCourseReviewTarget'
import ReviewHeader from './reviewItem/ReviewHeader.vue'
import ReviewContent from './reviewItem/ReviewContent.vue'
import ReviewBottom from './reviewItem/ReviewBottom.vue'
import ReviewReplies from './reviewItem/ReviewReplies.vue'

const { review, reviewVersion, loading } = defineProps<{
  review: Review
  reviewVersion?: string
  loading?: boolean
}>()

const emit = defineEmits<{
  (e: 'reviewDeleted', id: number): void
  (e: 'reviewConflict'): void
  (e: 'reload'): void
  (e: 'reviewEdit'): void
  (e: 'replyDeleted', reviewId: number, replyId: number): void
}>()

const message = useShadcnToast()
const dialog = useShadcnDialog()
const deleting = ref(false)
const route = useRoute()
const { userInfo, isLoggedIn } = useUser()
const courseReviewItem = useTemplateRef('courseReviewItem')
const reviewReplies = useTemplateRef('reviewReplies')
const repliesExpanded = ref(review.reply_count > 0)
let stopFocusAnimation: (() => void) | undefined

const toggleReplies = async () => {
  if (repliesExpanded.value) {
    repliesExpanded.value = false
    return
  }
  if (!review.is_deleted && review.reply_count === 0 && !isLoggedIn.value) {
    message.error('请先登录后再回复')
    return
  }
  repliesExpanded.value = true
  if (!review.is_deleted && review.reply_count === 0) {
    await nextTick()
    reviewReplies.value?.startReply()
  }
}

const focusReview = () => {
  const element = courseReviewItem.value
  if (!element) return

  stopFocusAnimation?.()
  stopFocusAnimation = scrollToReviewTarget(element)
}

// Scroll if has hash
onMounted(async () => {
  const hash = route.hash
  if (hash === `#review-${review.id}`) {
    await nextTick()
    focusReview()
  }
})

onUnmounted(() => {
  stopFocusAnimation?.()
})

const handleEdit = () => {
  emit('reviewEdit')
}

const handleDeleteReview = async () => {
  if (deleting.value) return
  const reviewId = review.id
  const version = reviewVersion
  deleting.value = true
  try {
    if (!(await dialog.confirm({
      title: '删除评价',
      description: '你确定要删除这条评价吗？删除以后不可恢复。',
      confirmText: '删除评价',
      destructive: true,
    }))) return
    if (!version) {
      message.warning('请重新加载评价后再删除。')
      emit('reviewConflict')
      return
    }
    const response = await api.delete({
      url: '/api/assessment/review/',
      query: { review_id: reviewId, version },
    })
    if (response.status === 409) {
      if (response.errors?.some(error => error.err_code === 'account_changed')) {
        message.warning('登录账号已变化，未执行本次删除。')
        return
      }
      message.warning('评价已更改或删除，未执行本次删除。请核对最新评价。')
      emit('reviewConflict')
      return
    }
    if (response.status !== 200) {
      throw new Error(response.errors?.map(error => error.err_msg).filter(Boolean).join('；') || '删除失败')
    }
    message.success('评价已成功删除')
    emit('reviewDeleted', reviewId)
  } catch (error) {
    console.error('Error deleting review:', error)
    message.error('删除评价失败，请稍后重试\n' + error)
  } finally {
    deleting.value = false
  }
}

const isAuthor = computed(() => review.author.id === userInfo.value?.id)

const handleReplyDeleted = (reviewId: number, replyId: number) => {
  emit('replyDeleted', reviewId, replyId)
}
</script>
