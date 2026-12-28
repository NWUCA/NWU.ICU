<template>
  <section aria-label="下载测速" :aria-busy="busy" class="space-y-4 text-sm">
    <div v-if="report?.enabled === false" class="rounded-lg border border-zinc-200 bg-zinc-50 p-4">
      <h4 class="font-medium">下载测速未启用</h4>
      <p class="mt-1 break-words leading-6 text-zinc-600">在 R2 环境中启用 <code>DOWNLOAD_STATS_ENABLED=true</code> 并完成数据库迁移后，可在此查看记录。</p>
    </div>
    <template v-else>
      <form class="flex flex-wrap items-end gap-3" @submit.prevent="load(draft)">
        <div class="grid w-full grid-cols-2 gap-3 sm:w-[17rem]">
          <div>
            <label for="metrics-kind" class="font-medium">传输类型</label>
            <ShadcnSelect id="metrics-kind" :value="draft.kind" :options="kinds" :disabled="busy"
              aria-label="传输类型" class="mt-2 w-full" @update:value="changeKind" />
          </div>
          <div>
            <label for="metrics-hours" class="font-medium">时间范围</label>
            <ShadcnSelect id="metrics-hours" :value="draft.hours" :options="ranges" :disabled="busy"
              aria-label="测速时间范围" class="mt-2 w-full" @update:value="changeHours" />
          </div>
        </div>
        <label class="w-full font-medium sm:min-w-48 sm:flex-1">用户 IP 或网段
          <input v-model.trim="draft.network" type="search" autocomplete="off" maxlength="64" :disabled="busy"
            placeholder="IPv4、IPv6 或 CIDR" :class="inputClass" />
        </label>
        <label class="w-full font-medium sm:min-w-48 sm:flex-1">文件路径
          <input v-model.trim="draft.path" type="search" autocomplete="off" maxlength="4096" :disabled="busy"
            placeholder="完整路径，如 /课程/讲义.pdf" :class="inputClass" />
        </label>
        <div class="flex gap-3">
          <button type="submit" class="btn-primary" :disabled="busy">
            <LoaderCircle v-if="busy" class="h-4 w-4 animate-spin" aria-hidden="true" />
            <Search v-else-if="changed" class="h-4 w-4" aria-hidden="true" />
            <RefreshCw v-else class="h-4 w-4" aria-hidden="true" />
            {{ busy ? '查询中…' : changed ? '查询' : '刷新' }}
          </button>
          <button type="button" class="btn-secondary" :disabled="busy" @click="load(defaults)">重置</button>
        </div>
      </form>
      <p v-if="error" role="alert" class="rounded-lg border border-red-200 bg-red-50 p-3 text-red-700">{{ error }}</p>
      <template v-if="report?.enabled">
        <p v-if="changed || applied.network" class="break-all text-xs leading-5 text-zinc-600">
          当前结果为近 {{ applied.hours }} 小时 · {{ kindLabels[applied.kind] }} · {{ applied.network || '全部 IP' }}
          <IpLocation :address="applied.network" :locations="report.ip_locations" class="ml-1" />
          · {{ applied.path || '全部文件' }}
        </p>
        <div class="grid gap-3 md:grid-cols-2">
          <dl v-for="item in summary" :key="item.label" :aria-label="item.label"
            class="grid grid-cols-3 gap-x-2 gap-y-3 rounded-lg border border-zinc-200 p-3 tabular-nums sm:p-4">
            <div class="col-span-2">
              <dt class="font-medium text-zinc-700">{{ item.label }} P50</dt>
              <dd class="mt-1 text-xl font-semibold tracking-tight sm:text-2xl">{{ speed(item.stats.p50) }}</dd>
            </div>
            <div class="text-right text-zinc-600">
              <dt class="text-xs">样本数</dt>
              <dd class="mt-1 font-medium">{{ item.stats.samples.toLocaleString() }}</dd>
            </div>
            <div v-for="(value, label) in { P10: item.stats.p10, P90: item.stats.p90, 均速: item.mean }" :key="label"
              class="border-t border-zinc-100 pt-2 text-xs sm:text-sm">
              <dt class="text-xs text-zinc-500">{{ label }}</dt>
              <dd class="mt-1 font-medium">{{ speed(value) }}</dd>
            </div>
          </dl>
        </div>
        <p class="text-xs leading-5 text-zinc-500">
          P50 为中位数。每次授权在有耗时的线路上各计一个样本，均速为总字节数除以总耗时。浏览器每 15 秒更新进度，结束时上报最终结果。仅有进度的记录按最近一次上报统计。未上报和原生预览不计入测速。
        </p>
        <section aria-label="测速明细" class="overflow-hidden rounded-lg border border-zinc-200">
          <div class="flex flex-wrap items-center justify-between gap-2 border-b border-zinc-200 px-4 py-3">
            <div class="flex flex-wrap items-baseline gap-x-4 gap-y-1">
              <h4 class="font-medium">测速明细 · {{ report.grants.toLocaleString() }} 次授权</h4>
              <span class="text-xs text-zinc-600">已完成 {{ report.completed.toLocaleString() }} 次 · 直连转中继 {{ report.switched.toLocaleString() }} 次</span>
            </div>
            <span class="text-xs text-zinc-500">最终上报 {{ report.reports.toLocaleString() }} 次 · 仅有进度 {{ report.partial.toLocaleString() }} 次 · 未上报 {{ (report.grants - report.reports - report.partial).toLocaleString() }} 次</span>
          </div>
          <template v-if="report.results.length">
            <div class="hidden bg-zinc-50 py-2 text-xs font-medium text-zinc-600 lg:grid" :class="rowClass" aria-hidden="true">
              <span>类型 / 文件 / 开始时间</span><span>用户 IP</span><span>R2 直连</span><span>中继</span><span>传输状态</span>
            </div>
            <ul class="divide-y divide-zinc-100">
              <li v-for="(row, index) in report.results" :key="index" class="grid grid-cols-2 gap-y-3 py-4 hover:bg-zinc-50/60" :class="rowClass">
                <div class="col-span-2 min-w-0 lg:col-span-1">
                  <div class="flex items-start gap-2">
                    <span class="shrink-0 rounded px-1.5 text-xs font-medium leading-5"
                      :class="row.kind === 'preview' ? 'bg-blue-50 text-blue-800' : 'bg-zinc-100 text-zinc-700'">{{ kindLabels[row.kind] }}</span>
                    <button v-if="row.path" type="button" :class="filterClass" :disabled="busy" :aria-label="`筛选文件 ${row.path}`" @click="load({ ...applied, path: row.path })">{{ row.path }}</button>
                    <span v-else class="break-all text-zinc-600">路径摘要 {{ row.file_key }}</span>
                  </div>
                  <p class="mt-1 text-xs leading-5 text-zinc-500"><time :datetime="row.started_at">{{ new Date(row.started_at).toLocaleString('zh-CN') }}</time> · {{ formatResourceSize(row.size) }}</p>
                </div>
                <div class="col-span-2 min-w-0 lg:col-span-1">
                  <span class="mr-2 text-xs text-zinc-500 lg:sr-only">用户 IP</span>
                  <button v-if="row.client_ip" type="button" :disabled="busy" :class="filterClass" class="font-mono text-[13px]"
                    :aria-label="`筛选 IP ${row.client_ip}`" @click="load({ ...applied, network: row.client_ip })">{{ row.client_ip }}</button>
                  <span v-else class="text-zinc-500">未记录</span>
                  <IpLocation :address="row.client_ip" :locations="report.ip_locations" class="mt-1 block" />
                </div>
                <div v-for="leg in legs(row)" :key="leg.label" class="tabular-nums">
                  <span class="mb-1 block text-xs text-zinc-500 lg:sr-only">{{ leg.label }}</span>
                  <span class="font-medium">{{ speed(leg.rate) }}</span>
                  <p v-if="leg.ms" class="mt-1 text-xs leading-5 text-zinc-500">
                    {{ formatResourceSize(leg.bytes) }} · {{ duration(leg.ms) }}
                  </p>
                </div>
                <div class="col-span-2 flex flex-wrap items-baseline gap-2 lg:col-span-1 lg:block">
                  <span :class="statusColor(row.status)">{{ row.status ? statuses[row.status] : '未上报' }}<template v-if="row.status === 'progress' && row.size"> · {{ progressPercent(row) }}%</template></span>
                  <p class="text-xs leading-5 text-zinc-500 lg:mt-1">{{ routeLabel(row) }}<template v-if="row.reason"> · {{ reasons[row.reason] }}</template></p>
                </div>
              </li>
            </ul>
          </template>
          <p v-else class="p-8 text-center text-zinc-500">没有匹配的下载测速记录。</p>
          <ReviewPagination v-if="report.grants > report.page_size" class="border-t border-zinc-200 p-4"
            :page="report.page" :page-count="Math.ceil(report.grants / report.page_size)" @update:page="load(applied, $event)" />
        </section>
        <p class="text-xs leading-5 text-zinc-500">
          测速记录保留 {{ report.retention_days }} 天。用户 IP 取自首次授权，归属地和运营商可能对应代理或 CDN 出口。
        </p>
      </template>
    </template>
  </section>
</template>

<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { LoaderCircle, RefreshCw, Search } from 'lucide-vue-next'
import ShadcnSelect from '@/components/common/ShadcnSelect.vue'
import ReviewPagination from '@/components/courseReview/ReviewPagination.vue'
import IpLocation from './IpLocation.vue'
import { api } from '@/lib/requests'
import { formatResourceSize } from '@/lib/resourceBrowser'
import type { DownloadMetric, DownloadMetrics, MetricKind } from '@/types/api/resourceTools'

const emit = defineEmits<{ (event: 'session-expired'): void }>()
const inputClass = 'mt-2 block h-10 w-full rounded-md border border-zinc-200 px-3 font-normal shadow-sm placeholder:text-zinc-400 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50'
const rowClass = 'gap-x-4 px-4 lg:grid-cols-[1.6fr_1.2fr_1fr_1fr_0.9fr]'
const filterClass = 'break-all rounded-sm text-left text-zinc-800 underline decoration-zinc-300 underline-offset-4 hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400'
const legs = (row: DownloadMetric) => [
  { label: 'R2 直连', rate: row.direct_bytes_per_sec, bytes: row.direct_bytes, ms: row.direct_ms },
  { label: '中继', rate: row.relay_bytes_per_sec, bytes: row.relay_bytes, ms: row.relay_ms },
]
const statuses = { progress: '仅有进度', complete: '已完成', failed: '失败', cancelled: '已取消' }
const progressPercent = (row: DownloadMetric) => Math.floor(((row.direct_bytes ?? 0) + (row.relay_bytes ?? 0)) * 100 / row.size)
const reasons = { slow: '低速', stall: '停滞', connect_error: '连接失败', interrupted: '中断' }
const statusColor = (status: DownloadMetric['status']) => status === 'complete' ? 'text-emerald-700' : status === 'failed' ? 'text-red-700' : 'text-zinc-500'
const speed = (rate: number | null) => rate === null ? '—' : `${formatResourceSize(rate)}/s`
const duration = (ms: number) => ms < 1000 ? `${ms} ms` : `${Number((ms / 1000).toFixed(2))} 秒`
function routeLabel(row: DownloadMetric) {
  if (row.initial === 'relay') return '中继'
  if (row.relay_bytes) return '直连转中继'
  return row.reason ? '尝试切换' : 'R2 直连'
}

type Filters = { kind: 'all' | MetricKind; hours: number; network: string; path: string }
const kindLabels = { all: '全部', download: '普通下载', preview: '预览' }
const kinds = Object.entries(kindLabels).map(([value, label]) => ({ value, label }))
const defaults: Filters = { kind: 'all', hours: 24, network: '', path: '' }
const draft = ref({ ...defaults })
const applied = ref({ ...defaults })
const changed = computed(() => draft.value.hours !== applied.value.hours || draft.value.network !== applied.value.network || draft.value.path !== applied.value.path)
const busy = ref(false)
const error = ref('')
const report = shallowRef<DownloadMetrics>()
const ranges = computed(() => {
  const maxHours = report.value?.enabled ? report.value.retention_days * 24 : defaults.hours
  const presets = [1, 6, 24, 3 * 24, 7 * 24, 14 * 24, 30 * 24, 90 * 24]
  return [...presets.filter(hours => hours < maxHours), maxHours].map(value => ({
    value, label: value > 24 ? `近 ${value / 24} 天` : `近 ${value} 小时`,
  }))
})
const summary = computed(() => {
  const data = report.value
  return data?.enabled ? [
    { label: 'R2 直连', stats: data.direct_stats, mean: data.direct_bytes_per_sec },
    { label: '中继', stats: data.relay_stats, mean: data.relay_bytes_per_sec },
  ] : []
})

const controller = new AbortController()
async function load(filters: Filters, page = 1) {
  if (busy.value) return
  busy.value = true
  error.value = ''
  const { kind, hours, network, path } = filters
  try {
    const response = await api.get({
      url: '/api/management/resources/download-metrics/',
      query: { hours, page, ...(kind !== 'all' && { kind }), ...(network && { network }), ...(path && { path }) },
      options: { signal: controller.signal },
    })
    if (controller.signal.aborted) return
    if ([401, 403, 404, 409].includes(response.status)) {
      report.value = undefined
      draft.value = { ...defaults }
      applied.value = { ...defaults }
      emit('session-expired')
      return
    }
    if (response.status !== 200 || typeof response.content?.enabled !== 'boolean') {
      throw new Error(response.errors?.[0]?.err_msg || '加载下载测速记录失败，请重试。')
    }
    report.value = response.content
    applied.value = { kind, hours, network, path }
    draft.value = { ...applied.value }
  } catch (cause) {
    if (!controller.signal.aborted) error.value = cause instanceof Error ? cause.message : '加载下载测速记录失败，请重试。'
  } finally {
    busy.value = false
  }
}
function changeKind(kind: string | number | null) {
  if (kind === 'all' || kind === 'download' || kind === 'preview') void load({ ...draft.value, kind })
}
function changeHours(hours: string | number | null) {
  if (typeof hours === 'number') void load({ ...draft.value, hours })
}
onMounted(() => load(defaults))
onBeforeUnmount(() => controller.abort())
</script>
