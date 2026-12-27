<template>
  <section v-if="active" class="surface-card p-5">
    <h2 class="font-semibold">编辑关于本站</h2>
    <p class="mt-1 text-sm text-zinc-500">正文使用与公告相同的格式，可插入链接和图片。</p>
    <LoadingSkeleton v-if="aboutLoading && !aboutLoaded" class="mt-4" label="正在加载关于本站" variant="form" />
    <template v-else>
      <div v-if="aboutError" class="mt-4 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700" role="alert">
        {{ aboutError }}
        <button type="button" class="ml-2 font-medium underline" @click="loadAbout(aboutConflict)">重试</button>
      </div>
      <label class="mt-5 block text-sm font-medium text-zinc-700">正文</label>
      <div class="mt-2"><GuestbookEditor v-model="aboutContent" appearance="shadcn" :disabled="aboutBusy || aboutLoading || Boolean(aboutError)" allow-images placeholder="输入关于本站的内容…" /></div>
      <div class="mt-5 flex flex-wrap items-center justify-end gap-3">
        <p v-if="aboutMessage" :role="aboutSucceeded ? 'status' : 'alert'" class="mr-auto flex w-full items-start gap-2 rounded-lg border bg-white p-3 text-sm" :class="aboutSucceeded ? 'border-zinc-200 text-zinc-700' : 'border-red-200 text-red-700'"><component :is="aboutSucceeded ? CheckCircle2 : CircleAlert" class="mt-0.5 h-4 w-4 shrink-0" aria-hidden="true" />{{ aboutMessage }}</p>
        <button v-if="aboutConflict" :disabled="aboutLoading" class="btn-secondary" @click="loadAbout(true)">放弃草稿并载入最新版</button>
        <button :disabled="aboutBusy || aboutLoading || aboutConflict || Boolean(aboutError)" class="btn-primary px-5" @click="saveAbout">{{ aboutBusy ? '正在保存…' : '保存内容' }}</button>
      </div>
    </template>
  </section>
</template>

<script setup lang="ts">
import { ref, watch } from 'vue'
import { CheckCircle2, CircleAlert } from 'lucide-vue-next'
import GuestbookEditor from '@/components/guestbook/GuestbookEditor.vue'
import LoadingSkeleton from '@/components/common/LoadingSkeleton.vue'
import { api } from '@/lib/requests'
import { errorMessage, useSectionLoader } from './useSectionLoader'

const { active, loadSession } = defineProps<{
  active: boolean
  loadSession: () => Promise<void>
}>()
const aboutLoaded = ref(false)
const aboutContent = ref('')
const aboutConflict = ref(false)
let aboutVersion: string | null = null
let savedAbout = ''
const about = useSectionLoader(loadSession)
const { loading: aboutLoading, error: aboutError } = about
const aboutBusy = ref(false)
const aboutMessage = ref('')
const aboutSucceeded = ref(false)

watch(aboutContent, content => {
  if (aboutSucceeded.value && content !== savedAbout) aboutMessage.value = ''
})

const loadAbout = async (discard = false) => {
  if (aboutBusy.value || (!discard && aboutLoaded.value && savedAbout !== aboutContent.value)) return
  return about.load('关于本站加载失败。',
    signal => api.get({ url: '/api/management/about/', options: { signal } }),
    data => {
      aboutVersion = data.about.update_time
      savedAbout = data.about.content
      aboutContent.value = savedAbout
      aboutConflict.value = false
      aboutMessage.value = ''
      aboutLoaded.value = true
    })
}

const saveAbout = async () => {
  if (aboutBusy.value || aboutError.value || aboutLoading.value || aboutConflict.value || !aboutLoaded.value) return
  aboutBusy.value = true
  aboutMessage.value = ''
  aboutSucceeded.value = false
  try {
    const response = await api.put({ url: '/api/management/about/', query: { content: aboutContent.value, expected_update_time: aboutVersion } })
    if (response.status === 403) { await loadSession(); return }
    aboutConflict.value = response.status === 409
    if (response.status !== 200) throw new Error(errorMessage(response.errors, '关于本站保存失败。'))
    aboutVersion = response.content.about.update_time
    savedAbout = response.content.about.content
    aboutContent.value = savedAbout
    aboutSucceeded.value = true
    aboutMessage.value = '内容已保存。'
  } catch (error) {
    aboutMessage.value = error instanceof Error ? error.message : '关于本站保存失败。'
  } finally { aboutBusy.value = false }
}

watch(() => active, visible => {
  if (visible) void loadAbout()
  else about.reset()
}, { immediate: true })
</script>
