<template>
  <div v-if="loading" class="divide-y divide-zinc-200" aria-label="正在加载留言" role="status">
    <span class="sr-only">正在加载留言</span>
    <div v-for="index in 3" :key="index" class="px-5 py-5 sm:px-6">
      <div class="flex gap-3 motion-safe:animate-pulse" aria-hidden="true">
        <div class="h-9 w-9 shrink-0 rounded-full bg-zinc-200" />
        <div class="min-w-0 flex-1">
          <div class="flex items-start justify-between gap-3">
            <div class="h-4 w-24 rounded bg-zinc-200" />
            <div class="h-4 w-12 rounded bg-zinc-100" />
          </div>
          <div class="mt-2 h-4 w-4/5 rounded bg-zinc-100" />
          <div class="mt-3 flex items-center gap-4">
            <div class="h-4 w-8 rounded bg-zinc-100" />
            <div class="h-4 w-8 rounded bg-zinc-100" />
          </div>
        </div>
      </div>
    </div>
  </div>

  <div v-else-if="entries.length" class="divide-y divide-zinc-200">
    <RouterLink
      v-for="entry in entries"
      :key="entry.id"
      :to="`/guestbook/${entry.id}`"
      class="block px-5 py-5 transition-colors hover:bg-zinc-50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-zinc-400 sm:px-6"
    >
      <div class="flex gap-3">
        <img
          v-if="entry.anonymous"
          :src="`/api/download/${entry.author.avatar}/`"
          alt="匿名用户头像"
          class="h-9 w-9 shrink-0 rounded-full border border-zinc-200 object-cover"
        />
        <UserAvatar
          v-else
          :avatar="entry.author.avatar"
          :uuid="entry.author.uuid"
          :has-avatar="entry.author.has_avatar"
          :alt="entry.author.nickname"
          class="h-9 w-9 shrink-0 rounded-full border border-zinc-200 object-cover"
        />

        <div class="min-w-0 flex-1">
          <div class="flex items-start justify-between gap-3">
            <span class="truncate text-sm font-semibold text-zinc-900">{{ entry.author.nickname }}</span>
            <Time :time="entry.created_at" class="shrink-0 whitespace-nowrap" />
          </div>
          <p class="mt-1.5 line-clamp-1 break-words text-sm leading-6 text-zinc-500">
            {{ guestbookPlainText(entry.content) }}
          </p>
          <div class="mt-2.5 flex items-center gap-3 text-xs text-zinc-500">
            <span v-if="!entry.is_deleted" class="inline-flex items-center gap-1">
              <ThumbsUp class="h-3.5 w-3.5" aria-hidden="true" />
              {{ entry.like_count }}
            </span>
            <span class="inline-flex items-center gap-1">
              <MessageCircle class="h-3.5 w-3.5" aria-hidden="true" />
              {{ entry.reply_count || 0 }}
            </span>
          </div>
        </div>
      </div>
    </RouterLink>
  </div>

  <div v-else-if="failed" class="px-5 py-16 text-center sm:px-6" role="alert">
    <p class="text-sm text-zinc-500">留言加载失败。</p>
    <button
      type="button"
      class="mt-3 min-h-10 rounded-md border border-zinc-200 bg-white px-4 text-sm font-medium text-zinc-900 shadow-sm transition-colors hover:bg-zinc-100 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2"
      @click="load"
    >
      重新加载
    </button>
  </div>

  <p v-else class="px-5 py-16 text-center text-sm text-zinc-500 sm:px-6">
    还没有留言。
  </p>
</template>

<script setup lang="ts">
import { onMounted, ref } from 'vue'
import { MessageCircle, ThumbsUp } from 'lucide-vue-next'
import Time from '@/components/tinyComponents/Time.vue'
import UserAvatar from '@/components/common/UserAvatar.vue'
import { guestbookPlainText } from '@/lib/guestbook'
import { api } from '@/lib/requests'
import type { GuestbookEntry } from '@/types/api/guestbook'

const entries = ref<GuestbookEntry[]>([])
const loading = ref(true)
const failed = ref(false)

const load = async () => {
  loading.value = true
  failed.value = false

  try {
    const response = await api.get({ url: '/api/guestbook/', query: { page: 1, pageSize: 3 }, options: { credentials: 'omit' } })
    if (response.status !== 200) throw new Error('获取留言失败')
    entries.value = response.content.results.slice(0, 3)
  } catch {
    failed.value = true
  } finally {
    loading.value = false
  }
}

onMounted(load)
</script>

<style scoped>
:deep(.app-time) { color: #71717a; }
:deep(.app-time:hover) { color: #18181b; }
</style>
