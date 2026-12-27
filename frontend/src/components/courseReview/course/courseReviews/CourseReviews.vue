<template>
  <section class="mt-6 min-w-0" :aria-busy="loading">
    <header ref="reviewHeader" class="mb-4 flex scroll-mt-24 flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
      <div>
        <h2 class="text-lg font-semibold tracking-tight text-zinc-950">同学评价</h2>
        <p class="mt-1 text-sm text-zinc-500">{{ courseData.total_review_count }} 条评价</p>
      </div>
      <button
        v-if="!userReviewed"
        :disabled="loadingEditor"
        type="button"
        class="inline-flex min-h-10 items-center justify-center rounded-md bg-zinc-950 px-4 py-2 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 sm:w-auto"
        @click="openEditor"
      >
        写下评价
      </button>
      <button
        v-else
        :disabled="loadingEditor"
        type="button"
        class="inline-flex min-h-10 items-center justify-center rounded-md bg-zinc-950 px-4 py-2 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 sm:w-auto"
        @click="openEditor"
      >
        编辑评价
      </button>
    </header>
    <p v-if="loadingEditor" role="status" class="mb-4 text-sm text-zinc-500">正在加载评价编辑器…</p>
    <div class="flex flex-wrap items-center gap-2" role="group" aria-label="评价筛选与排序">
      <div class="grid w-full min-w-0 grid-cols-2 gap-2 sm:flex sm:w-auto">
        <div class="min-w-0 sm:w-40">
          <ShadcnSelect
            :value="semesterSelectorValue"
            :options="semesterSelectorOptions"
            :loading="updatingSemesters"
            aria-label="学期"
            class="min-w-0 text-zinc-700 [&>span:first-child]:min-w-0 [&>span:first-child]:flex-1 [&>span:first-child]:truncate [&>span:first-child]:text-left"
            @update:value="updateSemester"
          />
        </div>
        <div class="min-w-0 sm:w-36">
          <ShadcnSelect
            :value="rankSelectorValue"
            :options="rankSelectorOptions"
            :loading="updatingRatings"
            aria-label="评分"
            class="min-w-0 text-zinc-700 [&>span:first-child]:min-w-0 [&>span:first-child]:flex-1 [&>span:first-child]:truncate [&>span:first-child]:text-left"
            @update:value="updateRating"
          />
        </div>
      </div>
      <div class="ml-auto">
        <DropdownMenuRoot>
          <DropdownMenuTrigger
            type="button"
            class="inline-flex min-h-10 items-center justify-center gap-2 rounded-md px-2 text-sm font-medium text-zinc-600 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 data-[state=open]:bg-zinc-100 data-[state=open]:text-zinc-950"
            :aria-label="`排序: ${sortSelectorLabel}`"
          >
            <ArrowDownUp class="h-4 w-4" aria-hidden="true" />
            {{ sortSelectorLabel }}
            <ChevronDown class="h-3.5 w-3.5 text-zinc-400" aria-hidden="true" />
          </DropdownMenuTrigger>
          <DropdownMenuPortal>
            <DropdownMenuContent
              align="end"
              :side-offset="4"
              :collision-padding="8"
              aria-label="评价排序方式"
              class="z-50 min-w-44 rounded-md border border-zinc-200 bg-white p-1 text-zinc-950 shadow-md outline-none"
            >
              <DropdownMenuRadioGroup :model-value="sortSelectorValue" @update:model-value="updateSort">
                <DropdownMenuRadioItem
                  v-for="option in sortSelectorOptions"
                  :key="option.value"
                  :value="option.value"
                  class="relative flex min-h-9 cursor-default select-none items-center rounded-sm py-2 pl-8 pr-3 text-sm outline-none data-[highlighted]:bg-zinc-100"
                >
                  <DropdownMenuItemIndicator class="absolute left-2">
                    <Check class="h-4 w-4" aria-hidden="true" />
                  </DropdownMenuItemIndicator>
                  {{ option.label }}
                </DropdownMenuRadioItem>
              </DropdownMenuRadioGroup>
            </DropdownMenuContent>
          </DropdownMenuPortal>
        </DropdownMenuRoot>
      </div>
    </div>

    <p v-if="missingReplyLink" role="status" class="mt-4 rounded-md bg-zinc-100 px-3 py-2 text-sm text-zinc-700">
      <template v-if="reviewQuery.semester || reviewQuery.rating">
        当前筛选结果中没有这条回复。
        <button type="button" class="underline" @click="clearFilters">清除筛选并重新定位</button>
      </template>
      <template v-else>找不到这条回复，链接可能已失效。</template>
    </p>
    <div :key="reviewResultsGeneration" class="mt-4 space-y-4">
      <div v-for="review in reviewsDisplayed" :key="review.id" class="min-w-0">
        <CourseReviewItem
          :review="review"
          :loading="loading"
          :review-version="review.id === courseData.request_user_review?.id ? courseData.request_user_review.version : undefined"
          @reviewDeleted="handleReviewDeleted"
          @review-conflict="handleReviewDeleted"
          @reload="emit('reloadData')"
          @reply-deleted="handleReplyDeleted"
          @review-edit="openEditor"
        />
      </div>
      <div v-if="reviewsDisplayed.length === 0" class="rounded-xl border border-dashed border-zinc-200 bg-white px-4 py-12 text-center text-sm text-zinc-500">
        暂时没有符合筛选条件的评价。
        <button v-if="!missingReplyLink && (reviewQuery.semester || reviewQuery.rating)" type="button" class="underline" @click="clearFilters">清除筛选</button>
      </div>
    </div>
    <div v-if="courseData.reviews.max_page > 1" class="mt-6 flex justify-center">
      <ReviewPagination
        :page="courseData.reviews.page"
        :page-count="courseData.reviews.max_page"
        @update:page="handlePageChange"
      />
    </div>
  </section>
  <ReviewEditorModal
    v-if="ReviewEditorModal && showEditor && userInfo"
    ref="reviewEditor"
    v-model="showEditor"
    :course-data="props.courseData"
    :user-id="userInfo.id"
    :review-id="editing?.id ?? null"
    :review-version="editing?.version"
    :conflict="conflict"
    @reload="reloadReview"
    @submit="handleSubmitReview"
    :submitting="isSubmittingReview"
    :init-content="initContent"
  />
</template>

<script setup lang="ts">
import { ref, computed, onScopeDispose, shallowRef, watch, watchEffect } from 'vue'
import { useRoute, useRouter, type LocationQueryRaw } from 'vue-router'
import { ArrowDownUp, Check, ChevronDown } from 'lucide-vue-next'
import { DropdownMenuContent, DropdownMenuItemIndicator, DropdownMenuPortal, DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuRoot, DropdownMenuTrigger } from 'reka-ui'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import { useShadcnToast } from '@/lib/useShadcnToast'
import { useUser } from '@/lib/useUser'
import { api } from '@/lib/requests'
import type { CourseData, ReviewDataBase } from '@/types/courseReview'
import type { APICourseInfo } from '@/types/api/courseReview/course'
import CourseReviewItem from '@/components/courseReview/course/courseReviews/CourseReviewItem.vue'
import type EditorModal from './ReviewEditorModal.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'

const emit = defineEmits<{
  (e: 'reloadData'): void
}>()

const props = defineProps<{
  courseData: CourseData
  loading: boolean
  reviewQuery: APICourseInfo['query']
}>()
// Reviews Toolbar
// - sort
enum SortMethods {
  MostlyLiked = 'liked',
  Newest = 'newest',
  Oldest = 'oldest',
  HighestRated = 'highest',
  LowestRated = 'lowest',
}

const message = useShadcnToast()
const { isLoggedIn, userInfo } = useUser()
const route = useRoute()
const router = useRouter()

const sortSelectorValue = computed({
  get: () => props.reviewQuery.sort ?? SortMethods.MostlyLiked,
  set: (sort: NonNullable<APICourseInfo['query']['sort']>) => updateFilter({ sort }),
})
const sortSelectorOptions = [
  {
    label: '最多点赞',
    value: SortMethods.MostlyLiked,
  },
  {
    label: '最新点评',
    value: SortMethods.Newest,
  },
  {
    label: '最旧点评',
    value: SortMethods.Oldest,
  },
  {
    label: '评分: 高-低',
    value: SortMethods.HighestRated,
  },
  {
    label: '评分: 低-高',
    value: SortMethods.LowestRated,
  },
]
const sortSelectorLabel = computed(() => sortSelectorOptions.find(option => option.value === sortSelectorValue.value)?.label ?? '最多点赞')
const updateSort = (value: unknown) => {
  const option = sortSelectorOptions.find(option => option.value === value)
  if (option) sortSelectorValue.value = option.value
}

// The URL updates before the new counts arrive. Only the opposite filter
// depends on those counts, so sorting and revising a choice remain available.
const loadedQuery = shallowRef(props.reviewQuery)
watchEffect(() => {
  if (!props.loading) loadedQuery.value = props.reviewQuery
})
const updatingSemesters = computed(() => loadedQuery.value.rating !== props.reviewQuery.rating)
const updatingRatings = computed(() => loadedQuery.value.semester !== props.reviewQuery.semester)

// - semester
const semesterSelectorValue = computed({
  get: () => props.reviewQuery.semester === undefined ? 'all' : String(props.reviewQuery.semester),
  set: (semester: string) => updateFilter({ semester: semester === 'all' ? undefined : Number(semester) }),
})
const semesterSelectorOptions = computed(() => {
  if (updatingSemesters.value) return [{ label: '正在更新学期…', value: semesterSelectorValue.value }]
  const { semesters, selected_semester_name } = props.courseData.reviews.facets
  const options = semesters
    .filter(it => it.semester__name?.trim())
    .map((it) => ({
      label: `${it.semester__name} (${it.count})`,
      value: String(it.semester_id),
    }))
  const value = semesterSelectorValue.value
  if (value !== 'all' && !options.some(option => option.value === value)) {
    const name = selected_semester_name?.trim() || '所选学期'
    const suffix = props.reviewQuery.rating ? '（无匹配）' : '（已无评价）'
    options.push({ label: props.loading ? '正在加载学期…' : name + suffix, value })
  }
  return [{ label: '全部学期', value: 'all' }, ...options]
})
const updateSemester = (value: string | number | null) => {
  if (typeof value === 'string') semesterSelectorValue.value = value
}

// - rank filter
const rankSelectorValue = computed({
  get: () => props.reviewQuery.rating ?? 0,
  set: (rating: number) => updateFilter({ rating: rating || undefined }),
})
const rankSelectorOptions = computed(() => updatingRatings.value ? [{ label: '正在更新评分…', value: rankSelectorValue.value }] : [
  { label: '全部评分', value: 0 },
  ...[5, 4, 3, 2, 1].map(value => {
    const count = props.courseData.reviews.facets.ratings.find(item => item.rating === value)?.count ?? 0
    return { label: `${value} 星 (${count})`, value, disabled: count === 0 }
  }),
])
const updateRating = (value: string | number | null) => {
  if (typeof value === 'number') rankSelectorValue.value = value
}

// - calculate result
const reviewsDisplayed = computed(() => props.courseData.reviews.results)
const missingReplyLink = computed(() => {
  const id = Number(/^#reply-(\d+)$/.exec(route.hash)?.[1])
  return !props.loading && id > 0 && !reviewsDisplayed.value.some(review =>
    review.focus_reply_id === id || review.reply.some(reply => reply.id === id))
})
const reviewResultsGeneration = ref(0)
// Reply cursors and notification targets belong to the server's current result snapshot.
watch(() => props.courseData.reviews, () => { reviewResultsGeneration.value += 1 })

const reviewHeader = ref<HTMLElement>()
const navigateReviews = async (query: LocationQueryRaw, hash = '') => {
  const failure = await router.push({ query, hash })
  if (!failure && !hash) reviewHeader.value?.scrollIntoView({ block: 'start' })
}
const updateFilter = (filter: Partial<APICourseInfo['query']>, hash = '') => {
  const query: LocationQueryRaw = { ...route.query, page: '1' }
  for (const [key, value] of Object.entries(filter)) {
    query[key] = value === undefined ? undefined : String(value)
  }
  void navigateReviews(query, hash)
}
const clearFilters = () => updateFilter({ semester: undefined, rating: undefined }, missingReplyLink.value ? route.hash : '')
const handlePageChange = (page: number) => navigateReviews({ ...route.query, page: String(page) })

const showEditor = ref(false)
const loadingEditor = ref(false)
const ReviewEditorModal = shallowRef<typeof EditorModal>()
const isSubmittingReview = ref(false)
const reviewEditor = ref<InstanceType<typeof EditorModal> | null>(null)
// A background refresh must never change the target or revision of an open editor.
const editing = ref<CourseData['request_user_review']>(null)
const conflict = ref(false)
let disposed = false
onScopeDispose(() => { disposed = true })
const openEditor = async () => {
  if (loadingEditor.value || showEditor.value) return
  if (!isLoggedIn.value) {
    message.error('请先登录')
    return
  }
  const source = props.courseData.request_user_review
  editing.value = source ? { ...source } : null
  if (!ReviewEditorModal.value) {
    loadingEditor.value = true
    try {
      ReviewEditorModal.value = (await import('./ReviewEditorModal.vue')).default
    } catch {
      if (!disposed) message.error('评价编辑器加载失败，请刷新页面后重试。')
      return
    } finally {
      loadingEditor.value = false
    }
    if (disposed) return
  }
  conflict.value = false
  showEditor.value = true
}

const refreshReviews = (content?: ReviewDataBase, reviewId?: number) => {
  const query: LocationQueryRaw = { ...route.query, page: '1' }
  for (const field of ['semester', 'rating'] as const) {
    if (content && props.reviewQuery[field] !== undefined && props.reviewQuery[field] !== content[field]) {
      delete query[field]
    }
  }
  const target = { path: route.path, query, hash: reviewId ? `#review-${reviewId}` : '' }
  // Course watches the route and reloads on change. Repeat saves can leave it unchanged.
  if (router.resolve(target).fullPath === route.fullPath) emit('reloadData')
  else void router.replace(target)
}

const handleReviewDeleted = () => refreshReviews()

const reloadReview = () => {
  showEditor.value = false
  refreshReviews()
}

const handleReplyDeleted = () => {
  emit('reloadData')
}

const handleSubmitReview = async (content: ReviewDataBase) => {
  const source = editing.value
  const editor = reviewEditor.value
  if (!editor || isSubmittingReview.value || conflict.value) return
  isSubmittingReview.value = true
  try {
    const resp = source
      ? await api.put({
        url: '/api/assessment/review/',
        query: { ...content, review_id: source.id, version: source.version },
      })
      : await api.post({
        url: '/api/assessment/review/',
        query: content,
      })
    if (editor !== reviewEditor.value) return
    if (resp.errors?.some(error => error.err_code === 'account_changed')) {
      message.warning('登录账号已变化，本次评价未提交。')
      return
    }
    if (resp.status === 409 || resp.errors?.some(error => error.err_code === 'review_has_exist')) {
      conflict.value = true
      return
    }
    if (resp.status !== 200 && resp.status !== 201) {
      throw new Error('Failed to submit review')
    }
    if (!editor.markPublished()) {
      message.warning('评价已发布，但浏览器未能清除旧草稿。再次打开时请核对内容。')
    }
    showEditor.value = false
    refreshReviews(content, resp.content.review_id)
  } catch (error) {
    console.error('Failed to submit review:', error)
    message.error('评价提交失败，请重试')
  } finally {
    isSubmittingReview.value = false
  }
}

const userReviewed = computed(() => {
  return !!props.courseData.request_user_review_id
})

type InitContent = ReviewDataBase | null

const initContent = computed<InitContent>(() => {
  const userReview = editing.value
  if (userReview) {
    return {
      course: props.courseData.id,
      content: userReview.content,
      rating: userReview.rating,
      anonymous: userReview.anonymous,
      difficulty: Number(userReview.difficulty),
      grade: Number(userReview.grade),
      homework: Number(userReview.homework),
      reward: Number(userReview.reward),
      semester: userReview.semester,
    }
  }
  return null
})
</script>
