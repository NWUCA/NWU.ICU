<template>
  <section aria-label="前端监控" :aria-busy="loading" class="space-y-4 text-sm">
    <div class="flex flex-wrap items-center justify-between gap-3">
      <div>
        <h2 class="text-lg font-semibold tracking-tight">前端监控</h2>
        <p v-if="report" class="mt-1 text-zinc-600">
          今日报错 <strong class="tabular-nums" :class="{ 'text-red-700': report.today_errors }">{{ report.today_errors.toLocaleString() }}</strong> 次
          <span class="text-xs text-zinc-500"> · 北京时间</span>
        </p>
      </div>
      <button type="button" class="btn-secondary" :disabled="loading" @click="refresh">
        <RefreshCw class="h-4 w-4" :class="{ 'motion-safe:animate-spin': loading }" aria-hidden="true" />
        {{ loading ? '刷新中…' : '刷新' }}
      </button>
    </div>
    <SectionError :state="section" @retry="refresh" />
    <LoadingSkeleton v-if="loading && !report" label="正在加载前端监控" />
    <template v-if="report">
      <section aria-label="版本对比" class="surface-card overflow-hidden">
        <div class="p-4">
          <h3 class="font-semibold">版本对比</h3>
          <p class="mt-1 text-xs leading-5 text-zinc-600">
            近 30 天按最近活动时间显示最多 10 个版本。性能采样率为 10%，耗时取第 75 百分位（P75）。首屏耗时计至应用挂载完成。
          </p>
        </div>
        <template v-if="report.releases.length">
          <div :class="releaseGrid" class="hidden bg-zinc-50 py-2 text-xs font-medium text-zinc-600 md:grid" aria-hidden="true">
            <span>版本 / 最近活动</span>
            <span>报错次数</span>
            <span v-for="metric in metrics" :key="metric.key">{{ metric.label }}</span>
          </div>
          <ul class="divide-y divide-zinc-100">
            <li v-for="version in report.releases" :key="version.release" :class="releaseGrid"
              class="grid grid-cols-3 gap-y-3 py-4 tabular-nums">
              <div class="col-span-2 min-w-0 md:col-span-1">
                <code class="break-all font-medium" :title="version.release">{{ shortVersion(version.release) }}</code>
                <time class="mt-1 block text-xs text-zinc-500" :datetime="version.last_at">{{ time(version.last_at) }}</time>
              </div>
              <div class="text-right md:text-left">
                <span class="block text-xs text-zinc-500 md:sr-only">报错次数</span>
                <span :class="{ 'text-red-700': version.errors }">{{ version.errors.toLocaleString() }}</span>
              </div>
              <div v-for="metric in metrics" :key="metric.key">
                <span class="block text-xs text-zinc-500 md:sr-only">{{ metric.label }}</span>
                <span class="font-medium">{{ duration(version[metric.key].p75_ms) }}</span>
                <span class="mt-1 block text-xs text-zinc-500">{{ version[metric.key].samples.toLocaleString() }} 个样本</span>
              </div>
            </li>
          </ul>
        </template>
        <p v-else class="border-t border-zinc-100 p-8 text-center text-zinc-500">暂无版本数据。</p>
      </section>

      <section aria-label="错误详情" class="surface-card overflow-hidden">
        <div class="p-4">
          <h3 class="font-semibold">错误详情</h3>
          <p class="mt-1 text-xs leading-5 text-zinc-600">按版本、页面、代码位置和异常来源合并同类错误。显示近 30 天最近发生的 50 组，浏览器取每组最后一次记录。</p>
        </div>
        <ul v-if="report.errors.length" class="divide-y divide-zinc-100 border-t border-zinc-100">
          <li v-for="(issue, index) in report.errors" :key="index"
            class="grid grid-cols-[1fr_auto] items-baseline gap-x-3 gap-y-2 p-4 md:grid-cols-[1.2fr_1.4fr_1fr_auto]">
            <div class="min-w-0 break-all">
              <strong class="font-semibold">{{ issue.error_type }}</strong>
              <p class="mt-1 text-xs text-zinc-600">
                <code>{{ issue.page }}</code>
                <template v-if="issue.context?.target_page && issue.context.target_page !== issue.page">
                  → <code>{{ issue.context.target_page }}</code>
                </template>
              </p>
              <p v-if="issue.context" class="mt-1 text-xs leading-5 text-zinc-600">
                {{ sources[issue.context.source] }} · {{ issue.context.mounted ? '挂载后' : '挂载前' }}
              </p>
            </div>
            <span class="text-right font-medium tabular-nums text-red-700 md:order-last">{{ issue.count.toLocaleString() }} 次</span>
            <div class="col-span-2 min-w-0 break-all text-xs text-zinc-600 md:col-span-1">
              <p>版本 <code :title="issue.release">{{ shortVersion(issue.release) }}</code></p>
              <p v-if="issue.context" class="mt-1">
                {{ categories[issue.context.category] }}
                <code v-if="issue.context.asset">{{ issue.context.asset }}</code>
              </p>
              <p class="mt-1">
                {{ issue.chunk === 'unknown' ? '未知脚本' : '脚本 ' + issue.chunk }}
                <template v-if="issue.line"> · 第 {{ issue.line }} 行<span v-if="issue.col">，第 {{ issue.col }} 列</span></template>
              </p>
            </div>
            <div class="col-span-2 text-xs leading-5 text-zinc-600 md:col-span-1">
              <time class="block tabular-nums" :datetime="issue.last_at">最近发生 {{ time(issue.last_at) }}</time>
              {{ issue.browser === 'Other' ? '其他浏览器' : issue.browser.replace('/', ' ') }}
            </div>
          </li>
        </ul>
        <p v-else class="border-t border-zinc-100 p-8 text-center text-zinc-500">近 30 天未收到前端报错。</p>
      </section>
    </template>
  </section>
</template>

<script setup lang="ts">
import { onMounted, shallowRef } from 'vue'
import { RefreshCw } from 'lucide-vue-next'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { api } from '@/lib/requests'
import type { MonitoringReport } from '@/types/api/management'
import type { ErrorContext } from '@/types/api/monitorEvents'
import SectionError from './SectionError.vue'
import { useSectionLoader } from './useSectionLoader'

const { loadSession } = defineProps<{ loadSession: () => Promise<void> }>()
const report = shallowRef<MonitoringReport>()
const sources: Record<ErrorContext['source'], string> = {
  router: '路由', vue: 'Vue 组件', window: '浏览器', rejection: '未处理的 Promise', preload: '资源预加载',
}
const categories: Record<ErrorContext['category'], string> = {
  module: '模块加载失败', style: '样式加载失败', preload: '预加载异常', resize: '布局观察器循环',
  analytics: '统计脚本异常', other_script: '其他脚本异常', runtime: '运行时异常',
}
const section = useSectionLoader(async () => {
  report.value = undefined
  await loadSession()
}, [401, 403, 404, 409])
const { loading } = section
const releaseGrid = 'gap-x-3 px-4 md:grid-cols-[1.4fr_1fr_1fr_1fr_1fr]'
const metrics = [
  { key: 'load', label: '首屏加载' },
  { key: 'route', label: '页面切换' },
  { key: 'directory', label: '目录渲染' },
] as const
const shortVersion = (value: string) => value === 'unknown' ? '未标记' : value.slice(0, 12)
const duration = (ms: number | null) => ms === null ? '—' : `${ms.toLocaleString('zh-CN')} ms`
const time = (value: string) => new Date(value).toLocaleString('zh-CN', { timeZone: 'Asia/Shanghai' })

const refresh = () => section.load('前端监控加载失败。',
  signal => api.get({ url: '/api/management/monitoring/', options: { signal } }),
  data => {
    if (!Array.isArray(data?.releases) || !Array.isArray(data.errors) || typeof data.today_errors !== 'number') {
      throw new Error('监控数据格式无效。')
    }
    report.value = data
  })
onMounted(refresh)
</script>
