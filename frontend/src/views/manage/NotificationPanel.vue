<template>
  <section v-if="active" class="surface-card p-5">
    <NotificationTests @session-expired="loadSession" />
    <div class="mt-6 border-t border-zinc-200 pt-5">
      <h2 class="font-semibold">Telegram 事件通知</h2>
      <p class="mt-2 text-sm text-zinc-600">选择要发到管理群组的事件。开关不影响站内通知和测试消息。</p>
    </div>
    <p v-if="telegramMessage" :role="telegramSucceeded ? 'status' : 'alert'" class="mt-4 flex items-start gap-2 rounded-lg border bg-white p-3 text-sm" :class="telegramSucceeded ? 'border-zinc-200 text-zinc-700' : 'border-red-200 text-red-700'"><component :is="telegramSucceeded ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />{{ telegramMessage }}</p>
    <LoadingSkeleton v-if="sectionLoading && !telegramLoaded" label="正在加载通知设置" variant="form" />
    <div v-else-if="telegramLoaded" class="mt-5 divide-y divide-zinc-200 rounded-xl border border-zinc-200">
      <div v-for="item in telegramSwitches" :key="item.key" class="flex items-center justify-between gap-4 p-4">
        <span><span class="block text-sm font-medium text-zinc-900">{{ item.label }}</span><span class="mt-1 block text-xs leading-5 text-zinc-500">{{ item.description }}</span></span>
        <SwitchRoot v-model="telegramSettings[item.key]" :aria-label="item.label" :disabled="telegramBusy || sectionLoading || sectionLoadFailed" class="inline-flex h-6 w-11 shrink-0 cursor-pointer items-center rounded-full border-2 border-transparent transition-colors focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:cursor-not-allowed disabled:opacity-50 data-[state=checked]:bg-zinc-950 data-[state=unchecked]:bg-zinc-200">
          <SwitchThumb class="pointer-events-none block h-5 w-5 rounded-full bg-white shadow-sm transition-transform data-[state=checked]:translate-x-5 data-[state=unchecked]:translate-x-0" />
        </SwitchRoot>
      </div>
    </div>
    <div class="mt-5 flex justify-end">
      <button :disabled="telegramBusy || sectionLoading || sectionLoadFailed || !telegramLoaded" class="btn-primary px-5" @click="saveTelegramSettings">{{ telegramBusy ? '正在保存…' : '保存设置' }}</button>
    </div>
  </section>
  <SectionError v-if="active" :state="section" @retry="loadTelegramSettings()" />
</template>

<script setup lang="ts">
import { reactive, ref, watch } from 'vue'
import { CheckCircle2, CircleAlert } from 'lucide-vue-next'
import { SwitchRoot, SwitchThumb } from 'reka-ui'
import NotificationTests from '@/components/manage/NotificationTests.vue'
import type { TelegramNotificationSettings } from '@/types/api/management'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { api } from '@/lib/requests'
import { errorMessage, useSectionLoader } from './useSectionLoader'
import SectionError from './SectionError.vue'

const { active, loadSession } = defineProps<{
  active: boolean
  loadSession: () => Promise<void>
}>()
const telegramLoaded = ref(false)
const section = useSectionLoader(loadSession)
const { loading: sectionLoading, failed: sectionLoadFailed } = section

const telegramSettings = reactive<TelegramNotificationSettings>({
  user_registration_enabled: true,
  guestbook_entry_enabled: true,
  course_review_enabled: true,
  reply_enabled: true,
})
const telegramSwitches: Array<{ key: keyof TelegramNotificationSettings; label: string; description: string }> = [
  { key: 'user_registration_enabled', label: '用户注册', description: '新用户提交注册并创建账号时通知。' },
  { key: 'guestbook_entry_enabled', label: '发表留言', description: '用户在留言板发布新的顶层留言时通知。' },
  { key: 'course_review_enabled', label: '发表课程评价', description: '用户发布新的课程评价时通知；编辑评价不重复通知。' },
  { key: 'reply_enabled', label: '发表回复', description: '留言、公告或课程评价出现新回复时通知。' },
]
const telegramBusy = ref(false)
const telegramMessage = ref('')
const telegramSucceeded = ref(false)

const loadTelegramSettings = async () => {
  if (telegramBusy.value) return
  telegramMessage.value = ''
  return section.load('Telegram 通知设置加载失败。',
    signal => api.get({ url: '/api/management/notifications/telegram/', options: { signal } }),
    data => {
      applyTelegramSettings(data)
      telegramLoaded.value = true
    })
}

function applyTelegramSettings(data: TelegramNotificationSettings) {
  if (!telegramSwitches.every(({ key }) => typeof data?.[key] === 'boolean')) {
    throw new Error('通知设置响应不完整，请刷新后重试。')
  }
  for (const { key } of telegramSwitches) telegramSettings[key] = data[key]
}

const saveTelegramSettings = async () => {
  if (telegramBusy.value || sectionLoading.value || sectionLoadFailed.value || !telegramLoaded.value) return
  telegramBusy.value = true; telegramMessage.value = ''
  try {
    const response = await api.post({ url: '/api/management/notifications/telegram/', query: { ...telegramSettings } })
    if (response.status === 403) { await loadSession(); return }
    if (response.status !== 200) throw new Error(errorMessage(response.errors, 'Telegram 通知设置保存失败。'))
    applyTelegramSettings(response.content)
    telegramSucceeded.value = true; telegramMessage.value = '设置已保存。'
  } catch (error) { telegramSucceeded.value = false; telegramMessage.value = error instanceof Error ? error.message : 'Telegram 通知设置保存失败。' } finally { telegramBusy.value = false }
}

watch(() => active, visible => {
  if (visible) void loadTelegramSettings()
  else section.reset()
}, { immediate: true })
</script>
