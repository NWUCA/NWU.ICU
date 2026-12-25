<template>
  <section aria-labelledby="notification-tests">
    <h2 id="notification-tests" class="font-semibold">通知测试</h2>
    <LoadingSkeleton v-if="loading" class="mt-4" label="正在加载通知渠道" :rows="2" />
    <LoadError v-else-if="loadError" class="mt-4" :message="loadError" @retry="loadChannels" />
    <ul v-else class="mt-4 divide-y divide-zinc-200 rounded-xl border border-zinc-200">
      <li v-for="channel in channels" :key="channel.id" class="flex items-center justify-between gap-3 p-4">
        <div class="min-w-0">
          <h3 class="text-sm font-medium text-zinc-900">{{ channel.label }}</h3>
          <p :id="`notification-target-${channel.id}`" class="mt-1 text-xs leading-5 text-zinc-600">
            {{ channel.unavailable || `发送到${channel.target}` }}
          </p>
          <p v-if="channel.message" :role="channel.success ? 'status' : 'alert'"
            class="mt-1 flex items-start gap-1.5 text-sm" :class="channel.success ? 'text-emerald-700' : 'text-red-700'">
            <component :is="channel.success ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />
            {{ channel.message }}
          </p>
        </div>
        <button type="button" class="btn-secondary shrink-0" :aria-label="`测试 ${channel.label}`"
          :aria-describedby="`notification-target-${channel.id}`" :aria-busy="channel.busy"
          :disabled="channel.busy || Boolean(channel.unavailable)" @click="sendTest(channel)">
          <LoaderCircle v-if="channel.busy" class="h-4 w-4 motion-safe:animate-spin" aria-hidden="true" />
          <Send v-else class="h-4 w-4" aria-hidden="true" />
          {{ channel.busy ? '发送中…' : '测试' }}
        </button>
      </li>
    </ul>
  </section>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { CheckCircle2, CircleAlert, LoaderCircle, Send } from 'lucide-vue-next'
import LoadError from '@/components/common/LoadError.vue'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { api } from '@/lib/requests'
import type { NotificationChannel } from '@/types/api/management'

type ChannelRow = NotificationChannel & { busy: boolean; message: string; success: boolean }

const emit = defineEmits<{ 'session-expired': [] }>()
const channels = ref<ChannelRow[]>([])
const loading = ref(true)
const loadError = ref('')

async function loadChannels() {
  loading.value = true
  loadError.value = ''
  try {
    const response = await api.get({ url: '/api/management/notifications/channels/' })
    if (response.status === 401 || response.status === 403) return emit('session-expired')
    if (response.status !== 200 || !response.content.channels?.length) {
      loadError.value = response.errors?.[0]?.err_msg || '通知渠道加载失败。'
      return
    }
    channels.value = response.content.channels.map(channel => ({
      ...channel, busy: false, message: '', success: false,
    }))
  } catch {
    loadError.value = '通知渠道加载失败。'
  } finally {
    loading.value = false
  }
}

async function sendTest(channel: ChannelRow) {
  if (channel.busy || channel.unavailable) return
  channel.busy = true
  channel.success = false
  channel.message = ''
  try {
    const response = await api.post({
      url: '/api/management/notifications/test/',
      query: { channel: channel.id },
    })
    if (response.status === 401 || response.status === 403) return emit('session-expired')
    if (response.status === 429 && response.retryAfter) {
      channel.message = `测试过于频繁，请在 ${response.retryAfter} 秒后重试。`
    } else if (response.status === 200 && response.content.channel === channel.id) {
      channel.success = true
      channel.message = response.data.message || '测试通知已发送。'
    } else {
      channel.message = response.errors?.[0]?.err_msg || '测试通知发送失败，请稍后重试。'
    }
  } catch {
    channel.message = '无法确认发送结果，请先查看是否收到测试通知。'
  } finally {
    channel.busy = false
  }
}

onMounted(loadChannels)
</script>
