<template>
  <div
    class="fixed inset-0 z-50 flex items-center justify-center overflow-y-auto bg-zinc-950/45 p-3 backdrop-blur-sm sm:p-4"
  >
    <div class="my-auto w-full max-w-4xl">
      <div
        class="flex max-h-[calc(100dvh-1.5rem)] min-h-0 flex-col overflow-hidden rounded-xl border border-zinc-200 bg-white shadow-xl sm:max-h-[92vh]"
        role="dialog"
        aria-modal="true"
        aria-labelledby="review-editor-heading"
      >
        <header class="flex shrink-0 items-center justify-between border-b border-zinc-200 px-4 py-4 sm:px-6 sm:py-5">
          <div class="min-w-0">
            <h3 id="review-editor-heading" class="text-lg font-semibold tracking-tight text-zinc-950 sm:text-xl">
              {{ initContent?.content ? '编辑评价' : '写下评价' }}
            </h3>
            <div class="mt-2 flex items-center gap-2 text-xs font-medium sm:text-sm">
              <span :class="step === 1 ? 'text-zinc-950' : 'text-zinc-500'" class="flex items-center gap-1.5">
                <span :class="step === 1 ? 'border-zinc-950 bg-zinc-950 text-white' : 'border-zinc-300 bg-white text-zinc-500'" class="flex h-5 w-5 items-center justify-center rounded-full border text-[11px]">1</span>
                写评价
              </span>
              <span class="h-px w-5 bg-zinc-300 sm:w-8" />
              <span :class="step === 2 ? 'text-zinc-950' : 'text-zinc-400'" class="flex items-center gap-1.5">
                <span :class="step === 2 ? 'border-zinc-950 bg-zinc-950 text-white' : 'border-zinc-300 bg-white text-zinc-400'" class="flex h-5 w-5 items-center justify-center rounded-full border text-[11px]">2</span>
                补充信息
              </span>
            </div>
          </div>
          <button
            type="button"
            class="ml-4 inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-md text-zinc-500 transition-colors hover:bg-zinc-100 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400"
            aria-label="关闭评价编辑器"
            :disabled="submitting"
            @click="closeModal"
          >
            <X class="h-5 w-5" />
          </button>
        </header>

        <LoadingSkeleton v-if="loading" class="min-h-72" label="正在加载评价编辑器" variant="form" />

        <main v-else class="min-h-0 flex-1 overflow-y-auto bg-zinc-50">
          <details v-for="entry in olderDrafts" :key="entry.reviewId ?? 'new'" class="mx-4 mt-4 rounded-lg border border-amber-200 bg-amber-50 p-3 text-sm text-amber-950 sm:mx-6"
            @toggle="toggleDraft(entry.reviewId, $event)">
            <summary class="cursor-pointer font-medium">查看旧草稿（{{ entry.reviewId ? '原评价 #' + entry.reviewId : '未发布' }}）</summary>
            <p class="my-2">仅供查看和复制，不会替换当前评价或更改匿名设置。</p>
            <Viewer v-if="expandedDrafts.has(entry.reviewId)" :value="entry.draft.content" :need-expand="false"
              class="max-h-72 overflow-auto rounded-md border bg-white p-2 text-zinc-900 [overflow-wrap:anywhere]" />
            <div class="mt-2 flex gap-4">
              <button type="button" class="underline" @click="copyDraft(entry)">复制正文</button>
              <button type="button" class="underline" @click="discardOlderDraft(entry)">舍弃旧草稿</button>
            </div>
            <p role="status">{{ copyStatus.get(entry.reviewId) }}</p>
          </details>
          <section v-if="step === 1" class="p-4 sm:p-6">
            <p class="mb-4 text-sm leading-6 text-zinc-500">
              先写下你的真实学习体验；评分与发布信息将在下一步补充。
            </p>
            <Editor
              v-model="content"
              :allowEdit="true"
              :withToolbar="true"
              class="review-editor min-h-[22rem] min-w-0 rounded-lg border border-zinc-200 bg-white shadow-sm sm:min-h-[28rem]"
            />
            <p class="mt-2 text-right text-xs" :class="content.length > 10000 ? 'text-red-600' : 'text-zinc-500'">
              {{ content.length.toLocaleString() }} / 10,000
            </p>
          </section>

          <section v-else :inert="submitting" class="p-4 sm:p-6">
            <div class="rounded-lg border border-zinc-200 bg-zinc-50 px-4 py-3">
              <div class="flex items-center justify-between gap-3">
                <h4 class="text-sm font-semibold text-zinc-800">你的评价内容</h4>
                <button
                  type="button"
                  class="shrink-0 text-sm font-medium text-zinc-950 hover:text-zinc-700 focus:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400"
                  @click="step = 1"
                  :disabled="submitting"
                >
                  返回修改
                </button>
              </div>
              <p class="mt-2 line-clamp-2 text-sm leading-6 text-zinc-600">{{ contentPreview }}</p>
            </div>

            <div class="mt-5 flex flex-wrap items-center gap-x-2 gap-y-1">
              <h4 class="text-base font-semibold text-zinc-900">补充课程信息</h4>
              <span class="text-sm text-zinc-500">不确定时，保留中间值即可</span>
            </div>

            <div class="mt-4 overflow-hidden rounded-xl border border-zinc-200 bg-white">
              <div class="border-b border-zinc-200 px-4 py-4 sm:px-5">
                <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                  <div>
                    <p class="font-medium text-zinc-800">总体评分</p>
                    <p class="mt-1 text-xs text-zinc-500">你会愿意把这门课推荐给同学吗？</p>
                  </div>
                  <div class="w-64 max-w-full space-y-1">
                    <ShadcnRating
                      v-model:value="rating"
                      label="总体评分"
                      color="yellow"
                      :readonly="false"
                      :disabled="submitting"
                      :size="24"
                      :aria-describedby="ratingDescriptionId"
                    />
                    <p :id="ratingDescriptionId" class="text-xs text-zinc-500">
                      <span class="font-medium text-zinc-950">{{ rating }} 分</span>
                      <span aria-hidden="true"> · </span>
                      {{ ratingDescriptions[rating - 1] }}
                    </p>
                  </div>
                </div>
              </div>

              <div class="divide-y divide-zinc-100 px-4 sm:px-5">
                <div v-for="metric in metrics" :key="metric.key" class="py-3.5">
                  <div class="flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
                    <p class="text-sm font-medium text-zinc-700">{{ metric.label }}</p>
                    <ReviewMetricScale v-model="metric.value.value" :disabled="submitting" :label="metric.label" :levels="metric.levels" :preference="metric.preference" />
                  </div>
                </div>
              </div>

              <div class="grid gap-4 border-t border-zinc-200 p-4 sm:grid-cols-2 sm:p-5">
                <label class="block text-sm font-medium text-zinc-700">
                  授课学期
                  <ShadcnSelect
                    v-model:value="selectedSemester"
                    :disabled="submitting"
                    :options="semesterOptions"
                    placeholder="选择学期"
                    class="mt-2"
                  />
                </label>
                <label class="flex cursor-pointer items-start gap-3 rounded-lg bg-zinc-50 px-3 py-3 text-sm text-zinc-700">
                  <input
                    id="anonymous"
                    :disabled="submitting"
                    v-model="isAnonymous"
                    type="checkbox"
                    class="mt-0.5 h-4 w-4 rounded border-zinc-300 accent-zinc-950 focus:ring-zinc-400"
                  />
                  <span>
                    <span class="block font-medium">匿名发布</span>
                    <span class="mt-1 block text-xs leading-5 text-zinc-500">开启后，不会在评价中展示你的名字和个人主页。</span>
                  </span>
                </label>
              </div>
            </div>
          </section>
        </main>

        <footer class="shrink-0 border-t border-zinc-200 bg-white p-4 sm:px-6 sm:py-4">
          <div v-if="conflict || staleDraft" role="alert" class="mb-2 text-sm text-amber-900">
            评价已更改或删除，旧稿无法直接发布。可先复制需要保留的内容。
            <button type="button" class="font-medium underline" @click="reloadReview">重新加载评价</button>
          </div>
          <p class="mb-2 text-xs" :class="saveState === 'failed' ? 'text-red-600' : 'text-zinc-500'" role="status">
            {{ saveState === 'failed' ? '草稿保存失败，请复制内容后再离开。' : saveState === 'saved' ? '草稿已自动保存在当前浏览器。' : saveState === 'pending' ? '正在保存草稿…' : '草稿会自动保存在当前浏览器。' }}
          </p>
          <div class="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
            <div class="flex flex-wrap items-center gap-2">
              <button v-if="!clearConfirmation" type="button" :disabled="submitting || loading"
                class="rounded-lg px-3 py-2 text-sm font-medium text-zinc-600 hover:bg-zinc-100 disabled:opacity-60"
                @click="clearConfirmation = true">清空草稿</button>
              <template v-else>
                <button type="button" :disabled="submitting || loading" class="rounded-lg px-3 py-2 text-sm font-medium text-zinc-600 hover:bg-zinc-100 disabled:opacity-60" @click="clearConfirmation = false">取消清空</button>
                <button type="button" :disabled="submitting || loading" class="rounded-lg bg-red-600 px-3 py-2 text-sm font-medium text-white hover:bg-red-700 disabled:opacity-60" @click="clearDraft">确认清空</button>
              </template>
              <button
                class="rounded-lg border border-zinc-300 bg-white px-4 py-2 text-sm font-medium text-zinc-700 transition-colors hover:bg-zinc-50 focus:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:cursor-not-allowed disabled:opacity-60"
                type="button"
                :disabled="submitting || loading"
                @click="step === 1 ? closeModal() : (step = 1)"
              >
                {{ step === 1 ? '取消' : '上一步' }}
              </button>
            </div>
            <div class="flex w-full min-w-0 items-center justify-end gap-3 sm:w-auto">
              <p
                v-if="(step === 1 && !isContentValid) || (step === 2 && !isFormValid)"
                class="min-w-0 break-words text-right text-xs leading-5 text-red-600"
                aria-live="polite"
              >
                {{ step === 1 ? '请先填写评价内容' : '请确认学期信息后再发布' }}
              </p>
              <button
                class="inline-flex min-h-10 shrink-0 items-center justify-center rounded-md bg-zinc-950 px-4 py-2 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:cursor-not-allowed disabled:bg-zinc-300 sm:px-5"
                type="button"
                :disabled="submitting || loading || (step === 1 ? !isContentValid : conflict || staleDraft || !isFormValid)"
                @click="step === 1 ? (step = 2) : submitReview()"
              >
                <LoaderCircle v-if="submitting" class="mr-2 h-4 w-4 animate-spin" />
                {{ step === 1 ? '继续' : submitting ? '发布中...' : '发布评价' }}
              </button>
            </div>
          </div>
        </footer>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { computed, onMounted, onUnmounted, ref, useId, watch } from 'vue'
import { LoaderCircle, X } from 'lucide-vue-next'
import { api } from '@/lib/requests'
import type { CourseData, ReviewDataBase } from '@/types/courseReview'
import { APISemesterList } from '@/types/api/courseReview/course'
import Editor from '@/components/tiptap/editor/Editor.vue'
import Viewer from '@/components/tiptap/viewer/Viewer.vue'
import ReviewMetricScale from './ReviewMetricScale.vue'
import { reviewMetrics } from '@/lib/reviewMetrics'
import { useCourseReviewDraft } from '@/lib/useCourseReviewDraft'
import { clearCourseReviewDraft, otherReviewDrafts } from '@/lib/courseReviewDraft'
import { reviewPlainText } from '@/lib/reviewPlainText'
import { sanitizeUserRichText } from '@/lib/richText'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import ShadcnRating from '@/components/common/ShadcnRating.vue'
import { useShadcnDialog } from '@/lib/useShadcnDialog'

const props = defineProps<{
  courseData: CourseData
  modelValue: boolean
  submitting: boolean
  initContent: ReviewDataBase | null
  userId: number
  reviewId: number | null
  reviewVersion?: string
  conflict?: boolean
}>()

const emit = defineEmits<{
  (e: 'update:modelValue', value: boolean): void
  (e: 'submit', content: ReviewDataBase): void
  (e: 'reload'): void
}>()

const step = ref<1 | 2>(1)
const ratingDescriptionId = `review-rating-description-${useId()}`
const ratingDescriptions = ['很不推荐', '不太推荐', '一般', '推荐', '强烈推荐']
const dialog = useShadcnDialog()
const readOlderDrafts = () => otherReviewDrafts(props.userId, props.courseData.id, props.reviewId)
const olderDrafts = ref(readOlderDrafts())
type OlderDraft = ReturnType<typeof readOlderDrafts>[number]
const expandedDrafts = ref(new Set<number | null>())
const copyStatus = ref(new Map<number | null, string>())
const toggleDraft = (id: number | null, event: Event) => {
  if ((event.target as HTMLDetailsElement).open) expandedDrafts.value.add(id)
  else expandedDrafts.value.delete(id)
}
const copyDraft = async ({ reviewId, draft }: OlderDraft) => {
  const text = reviewPlainText(draft.content)
  if (typeof ClipboardItem !== 'undefined' && typeof navigator.clipboard?.write === 'function') {
    try {
      await navigator.clipboard.write([new ClipboardItem({
        'text/plain': new Blob([text], { type: 'text/plain' }),
        'text/html': new Blob([sanitizeUserRichText(draft.content)], { type: 'text/html' }),
      })])
      copyStatus.value.set(reviewId, '已复制正文。')
      return
    } catch {
      // Some browsers allow plain-text clipboard access only.
    }
  }
  try {
    await navigator.clipboard.writeText(text)
    copyStatus.value.set(reviewId, '仅复制了文字。图片和附件请从上方旧稿中单独保存。')
  } catch {
    copyStatus.value.set(reviewId, '请选中上方正文手动复制。')
  }
}
const discardOlderDraft = async (entry: OlderDraft) => {
  if (!await dialog.confirm({
    title: '舍弃旧草稿',
    description: '删除后无法恢复，当前评价不受影响。',
    confirmText: '确认舍弃',
    destructive: true,
  })) return
  clearCourseReviewDraft(props.userId, props.courseData.id, entry.reviewId, entry.draft)
  olderDrafts.value = readOlderDrafts()
  copyStatus.value.delete(entry.reviewId)
  expandedDrafts.value.delete(entry.reviewId)
}
const confirmingClose = ref(false)
const initialDraft = {
  content: props.initContent?.content || '',
  anonymous: props.initContent?.anonymous ?? false,
  rating: props.initContent?.rating || 3,
  semester: props.initContent?.semester ?? null,
  difficulty: props.initContent?.difficulty || 3,
  homework: props.initContent?.homework || 3,
  grade: props.initContent?.grade || 3,
  reward: props.initContent?.reward || 3,
}
const {
  content,
  anonymous: isAnonymous,
  rating,
  semester: selectedSemester,
  difficulty,
  homework,
  grade,
  reward,
  saveState,
  staleDraft,
  isDirty,
  hasDraftContent,
  initializeSemester,
  persist,
  clear,
  preparePublish,
  markPublished,
} = useCourseReviewDraft(props.userId, props.courseData.id, props.reviewId, initialDraft, props.reviewVersion)
const clearConfirmation = ref(false)
const semesterData = ref<APISemesterList['response'] | null>(null)

watch([content, isAnonymous, rating, selectedSemester, difficulty, homework, grade, reward], () => {
  clearConfirmation.value = false
})

const metrics = [
  { ...reviewMetrics.difficulty, value: difficulty },
  { ...reviewMetrics.homework, value: homework },
  { ...reviewMetrics.grade, value: grade },
  { ...reviewMetrics.reward, value: reward },
] as const

// Historical terms can be added after newer ones. Keep IDs for drafts and submission.
const semesterOrder = (name: string) => {
  const match = /^(\d{4})-(春|秋)$/.exec(name)
  return match ? Number(match[1]) * 2 + Number(match[2] === '秋') : 0
}

const semesterOptions = computed(() => {
  if (!semesterData.value) return []
  return Object.entries(semesterData.value)
    .filter(([, name]) => name?.trim())
    .map(([key, value]) => ({ label: value, value: Number(key) }))
    .sort((a, b) => semesterOrder(b.label) - semesterOrder(a.label) || b.value - a.value)
})

watch(semesterOptions, (options) => {
  initializeSemester(term => {
    if (term === null && !props.initContent) return options[0]?.value ?? null
    return options.find(option => option.value === term)?.value ?? null
  })
})

const isContentValid = computed(() => {
  const plainText = reviewPlainText(content.value, false).trim()
  return plainText.length > 0 && content.value.length <= 10_000
})
const contentPreview = computed(() => reviewPlainText(content.value).replace(/\s+/g, ' ').trim())
const isFormValid = computed(() => isContentValid.value && rating.value > 0 && difficulty.value > 0 && homework.value > 0 && grade.value > 0 && reward.value > 0 && selectedSemester.value !== null)

const semesterListRequest = api.get({ url: '/api/assessment/semester/' })
const loading = ref(true)

onMounted(async () => {
  document.body.style.overflow = 'hidden'
  const response = await semesterListRequest
  semesterData.value = response.content
  loading.value = false
})

const submitReview = () => {
  if (props.conflict || staleDraft.value || props.submitting) return
  preparePublish()
  emit('submit', {
    course: props.courseData.id,
    content: content.value,
    rating: rating.value,
    anonymous: isAnonymous.value,
    difficulty: difficulty.value,
    grade: grade.value,
    homework: homework.value,
    reward: reward.value,
    semester: selectedSemester.value!,
  })
}

const closeModal = async () => {
  if (confirmingClose.value || props.submitting) return
  confirmingClose.value = true
  try {
    const saved = persist()
    if (hasDraftContent.value && isDirty.value) {
      if (!(await dialog.confirm({
        title: '关闭评价编辑器',
        description: saved ? '草稿已自动保存。确定要关闭评价编辑器吗？' : '草稿保存失败，关闭可能丢失内容。确定关闭吗？',
        confirmText: '关闭编辑器',
        cancelText: '继续编辑',
      }))) return
    }
    emit('update:modelValue', false)
  } finally {
    confirmingClose.value = false
  }
}

const reloadReview = async () => {
  if (!await dialog.confirm({
    title: '重新加载评价',
    description: '将放弃当前草稿并重新加载课程。需要保留的文字请先复制。',
    confirmText: '放弃草稿并重载',
    cancelText: '保留草稿',
    destructive: true,
  })) return
  clear()
  emit('reload')
}

const handleBeforeUnload = (event: BeforeUnloadEvent) => {
  persist()
  if (hasDraftContent.value && isDirty.value) event.preventDefault()
}

const clearDraft = () => {
  clear()
  step.value = 1
  clearConfirmation.value = false
}

defineExpose({ markPublished })

onMounted(() => window.addEventListener('beforeunload', handleBeforeUnload))
onUnmounted(() => {
  window.removeEventListener('beforeunload', handleBeforeUnload)
  document.body.style.overflow = 'auto'
})

watch(() => props.modelValue, (visible) => {
  if (visible) window.addEventListener('beforeunload', handleBeforeUnload)
  else window.removeEventListener('beforeunload', handleBeforeUnload)
})
</script>

<style scoped>
.review-editor :deep(.border-gray-200) { border-color: #e4e4e7; }
.review-editor :deep(.bg-gray-100) { background-color: #f4f4f5; }
.review-editor :deep(.text-gray-700) { color: #3f3f46; }
.review-editor :deep(.tiptap) { margin-left: 0; overflow-wrap: anywhere; }
.review-editor :deep(.tiptap a) { color: #18181b; }
.review-editor :deep(.tiptap pre) { max-width: 100%; overflow-x: auto; }
.review-editor :deep(.tableWrapper) { max-width: 100%; overflow-x: auto; }
</style>
