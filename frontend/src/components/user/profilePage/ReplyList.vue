<template>
  <div class="min-w-0">
    <div v-if="data && data.results.length > 0" class="space-y-4">
      <article
        v-for="reply in data.results"
        :key="reply.id"
        class="min-w-0 rounded-xl border border-zinc-200 bg-white p-4 shadow-sm sm:p-5"
      >
        <header class="mb-3 flex min-w-0 flex-col gap-1.5 sm:flex-row sm:items-start sm:justify-between sm:gap-4">
          <router-link
            :to="getReplyRoute(reply.course.id, reply.reply.id)"
            class="min-w-0 rounded-sm break-words text-base font-semibold leading-6 text-zinc-950 underline-offset-4 hover:underline focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2"
          >
            {{ reply.course.name }}
          </router-link>
          <Time :time="reply.datetime" class="shrink-0 whitespace-nowrap" />
        </header>
        <div class="mb-4 min-w-0">
          <div class="rounded-lg border border-zinc-100 bg-zinc-50 p-3 text-sm leading-6 text-zinc-500 [overflow-wrap:anywhere]">
            <ReviewPlainText :content="reply.review.content" />
          </div>
          <p class="mt-3 whitespace-pre-wrap break-words text-sm leading-7 text-zinc-700 [overflow-wrap:anywhere]">{{ reply.reply.content }}</p>
        </div>
        <footer class="flex justify-end border-t border-zinc-100 pt-3">
          <button
            type="button"
            class="inline-flex min-h-8 items-center justify-center rounded-md border border-zinc-200 bg-white px-3 py-1 text-xs font-medium text-zinc-700 shadow-sm transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2"
            @click="$router.push(getReplyRoute(reply.course.id, reply.reply.id))"
          >
            查看原文
          </button>
        </footer>
      </article>
      <div class="space-y-4 pt-2">
        <div class="flex flex-wrap items-center justify-between gap-3 text-xs text-zinc-500">
          <span>
            第 {{ (currentPage - 1) * pageSize + 1 }} -
            {{ Math.min(currentPage * pageSize, data.count) }} 条，共
            {{ data.count }} 条
          </span>
          <label class="inline-flex items-center gap-2">
            <span>每页</span>
            <select
              :value="pageSize"
              aria-label="每页条数"
              class="h-8 rounded-md border border-zinc-200 bg-white px-2 text-xs text-zinc-700 shadow-sm focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2"
              @change="handlePageSizeChange(Number(($event.target as HTMLSelectElement).value))"
            >
              <option v-for="size in [10, 20, 30, 40]" :key="size" :value="size">{{ size }} 条</option>
            </select>
          </label>
        </div>
        <ReviewPagination
          :page="currentPage"
          :page-count="data.max_page"
          @update:page="handlePageChange"
        />
      </div>
    </div>
    <LoadError v-else-if="missingPage" message="这一页不存在，请返回第一页" :retryable="false">
      <button type="button" class="rounded-md border px-4 py-2 text-sm" @click="handlePageChange(1)">返回第一页</button>
    </LoadError>
    <LoadError v-else-if="errorDetail" :message="errorDetail" @retry="retryKey++" />
    <div v-else-if="data && data.results.length === 0" class="rounded-xl border border-zinc-200 bg-white px-4 py-12 text-center">
      <p class="text-sm text-zinc-500">暂无评论</p>
    </div>
    <LoadingSkeleton v-else label="正在加载评论" />
  </div>
</template>

<script setup lang="ts">
// Import necessary components and types
import { api } from '@/lib/requests'
import { APIUserActivitiesReply } from '@/types/api/user/profilePage'
import { computed, nextTick, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import LoadError from '@/components/common/LoadError.vue'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import ReviewPlainText from '@/components/tinyComponents/ReviewPlainText.vue'
import Time from '@/components/tinyComponents/Time.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'

// Define props
const props = defineProps<{
  id?: string
}>()

// Define reactive data
type DataType = APIUserActivitiesReply['response']
const data = ref<DataType | null>(null)
const route = useRoute()
const router = useRouter()
const currentPage = computed(() => {
  const page = Number(route.query.page)
  return Number.isSafeInteger(page) && page > 0 ? page : 1
})
const pageSize = computed(() => {
  const size = Number(route.query.pageSize)
  return [10, 20, 30, 40].includes(size) ? size : 10
})
const errorDetail = ref<string | null>(null)
const retryKey = ref(0)
const missingPage = ref(false)

const getReplyRoute = (courseId: number, replyId: number) => ({
  name: 'courseReviewItem',
  params: { id: courseId },
  hash: `#reply-${replyId}`,
})

// Fetch data function
const fetchData = async (isCurrent: () => boolean) => {
  data.value = null
  missingPage.value = false
  errorDetail.value = null
  if (!props.id) {
    return
  }
  try {
    const response = await api.get({
      url: '/api/assessment/user/activities/reply/:id/',
      params: {
        id: parseInt(props.id),
      },
      query: {
        page: currentPage.value,
        page_size: pageSize.value,
      },
    })
    if (!isCurrent()) return
    if (response.status === 404 && currentPage.value > 1) {
      missingPage.value = true
      return
    }
    if (response.status !== 200) {
      console.error('API request failed:', response.status)
      errorDetail.value = response.errors?.[0]?.err_msg || '获取评论失败，请重试'
      return
    }
    data.value = response.content
    // Router restoration runs before the async list is tall enough to scroll.
    const top = window.history.state?.scroll?.top
    if (typeof top === 'number' && top > 0) {
      await nextTick()
      if (isCurrent()) window.scrollTo({ top, behavior: 'instant' })
    }
  } catch (error) {
    if (!isCurrent()) return
    console.error('Failed to fetch replies:', error)
    errorDetail.value = '获取评论失败，请重试'
  }
}

// Watch for changes and fetch data
watch([() => props.id, currentPage, pageSize, retryKey], (_state, _oldState, onCleanup) => {
  let current = true
  onCleanup(() => { current = false })
  void fetchData(() => current)
}, { immediate: true })

// Page change handler
const handlePageChange = (page: number) => {
  void router.push({ query: { ...route.query, page: String(page) } })
}

// Page size change handler
const handlePageSizeChange = (size: number) => {
  void router.push({ query: { ...route.query, page: '1', pageSize: String(size) } })
}
</script>

<style scoped>
:deep(.app-time) { color: #71717a; }
:deep(.app-time:hover) { color: #18181b; }
</style>
