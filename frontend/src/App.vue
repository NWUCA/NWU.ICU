<template>
  <ShadcnFeedbackProvider>
    <div class="flex min-h-screen flex-col">
      <NavBar v-if="!isManagement" />
      <div class="flex flex-1 flex-col bg-zinc-50 text-zinc-950" :class="isManagement ? 'management-shell' : 'home-shell'">
        <div class="flex-1">
          <RouterView />
        </div>
        <footer v-if="!isManagement && !isMessagePage" class="flex flex-wrap items-center justify-center gap-x-2 gap-y-1 px-4 py-5 text-center text-xs text-zinc-500">
          <span>{{ siteConfig.footer_start_year ? `${siteConfig.footer_start_year}-` : '' }}{{ new Date().getFullYear() }} {{ siteConfig.site_name }}</span>
          <template v-for="{ label, url, commit } in versions" :key="label">
            <span aria-hidden="true">·</span>
            <a v-if="url" :href="url" :title="commit" target="_blank" rel="noopener noreferrer" class="hover:text-gray-700 hover:underline">{{ label }} {{ shortCommit(commit) }}</a>
            <span v-else :title="commit">{{ label }} {{ shortCommit(commit) }}</span>
          </template>
        </footer>
      </div>
    </div>
    <CaptchaChallenge />
  </ShadcnFeedbackProvider>
</template>

<script lang="ts" setup>
import { siteConfig } from '@/lib/siteConfig'
import { computed, onBeforeUnmount, watch } from 'vue'
import { useRoute } from 'vue-router'
import ShadcnFeedbackProvider from '@/components/common/ShadcnFeedbackProvider.vue'
import NavBar from '@/components/NavBar.vue'
import CaptchaChallenge from '@/components/common/CaptchaChallenge.vue'

const route = useRoute()
const isMessagePage = computed(() => /^\/message(?:\/|$)/.test(route.path))
const isManagement = computed(() => Boolean(route.meta.isManagement))
const previousTheme = document.documentElement.getAttribute('data-ui-theme')
watch(isManagement, (management) => {
  document.documentElement.setAttribute('data-ui-theme', management ? 'management' : 'shadcn')
}, { immediate: true, flush: 'sync' })
onBeforeUnmount(() => {
  if (previousTheme === null) document.documentElement.removeAttribute('data-ui-theme')
  else document.documentElement.setAttribute('data-ui-theme', previousTheme)
})
const frontendCommit = import.meta.env.VITE_FRONTEND_COMMIT
const backendCommit = import.meta.env.VITE_BACKEND_COMMIT
const commitUrl = (repositoryUrl: string, commit: string) => {
  if (!/^[a-f\d]{7,40}$/i.test(commit)) return ''
  try {
    const url = new URL(repositoryUrl)
    if (url.protocol !== 'https:') return ''
    return `${url.href.replace(/\/$/, '').replace(/\.git$/, '')}/commit/${commit}`
  } catch {
    return ''
  }
}
const versions = computed(() => {
  const frontend = { label: '前端', url: commitUrl(siteConfig.frontend_repository_url, frontendCommit), commit: frontendCommit }
  const backend = { label: '后端', url: commitUrl(siteConfig.backend_repository_url, backendCommit), commit: backendCommit }
  if (frontendCommit === backendCommit && frontend.url === backend.url) {
    return [{ ...frontend, label: '版本' }]
  }
  return [frontend, backend]
})
const shortCommit = (commit: string) => commit === 'unknown' ? 'unknown' : commit.slice(0, 8)
</script>

<style scoped>
.home-shell footer a:hover {
  color: #18181b;
}
</style>
