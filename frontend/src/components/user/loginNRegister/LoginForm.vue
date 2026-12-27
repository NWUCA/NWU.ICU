<template>
  <section :aria-labelledby="`${formId}-heading`" class="w-full p-6">
    <header class="mb-6 pr-10">
      <h2 :id="`${formId}-heading`" class="text-xl font-semibold tracking-tight text-zinc-950">
        {{ activeMode === 'login' ? '登录账号' : '注册账号' }}
      </h2>
    </header>
    <div v-if="!registration" ref="formContent">
      <LoginTabContent
        v-if="activeMode === 'login'"
        :loading="loading"
        :id-prefix="idPrefix"
        @login-success="handleLoginSuccess"
        @update:loading="updateLoading"
        @close-modal="emit('close-modal')"
      />
      <RegisterTabContent
        v-else
        :loading="loading"
        :id-prefix="idPrefix"
        @register-success="handleRegisterSuccess"
        @register-unknown="registration = 'unknown'"
        @update:loading="updateLoading"
      />
    </div>
    <div
      v-else
      role="status"
      class="mt-5 space-y-2 rounded-md border p-3 text-sm leading-6"
      :class="needsLogin ? 'border-amber-200 bg-amber-50 text-amber-900' : 'border-emerald-200 bg-emerald-50 text-emerald-800'"
    >
      <template v-if="registration === 'unsent'">
        <p>账号已创建，激活邮件发送失败，无需重复注册。</p>
        <p>请用刚注册的用户名和密码尝试登录，再点击“重新发送激活邮件”。</p>
      </template>
      <p v-else-if="registration === 'unknown'">暂时无法确认账号是否已创建。请先用刚才的用户名和密码尝试登录，确认注册结果。</p>
      <p v-else>注册成功！请检查你的邮箱，点击激活链接完成账号激活。</p>
    </div>
    <footer class="mt-6 border-t border-zinc-100 pt-5 text-center text-sm text-zinc-500">
      <span v-if="!needsLogin">{{ activeMode === 'login' ? '还没有账号？' : '已有账号？' }}</span>
      <button
        type="button"
        :disabled="loading"
        class="ml-1 rounded-sm font-medium text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:cursor-wait disabled:opacity-50"
        @click="setActiveMode(activeMode === 'login' ? 'register' : 'login')"
      >
        {{ needsLogin ? '去登录' : activeMode === 'login' ? '注册' : '登录' }}
      </button>
    </footer>
  </section>
</template>

<script lang="ts" setup>
import { computed, nextTick, ref, useId } from 'vue'
import LoginTabContent from './LoginTabContent.vue'
import RegisterTabContent from './RegisterTabContent.vue'
import type { APILogin, APIRegister } from '@/types/api/user/user'

type UserProfile = APILogin['response']
type AuthMode = 'login' | 'register'

withDefaults(defineProps<{ idPrefix?: string }>(), { idPrefix: '' })

const formId = useId()
const formContent = ref<HTMLDivElement | null>(null)
const activeMode = ref<AuthMode>('login')
const loading = ref(false)
const registration = ref<'sent' | 'unsent' | 'unknown' | null>(null)
const needsLogin = computed(() => registration.value === 'unsent' || registration.value === 'unknown')

const emit = defineEmits<{
  (e: 'close-modal'): void
  (e: 'login-success', data: UserProfile): void
}>()

const setActiveMode = async (mode: AuthMode) => {
  if (loading.value || activeMode.value === mode) return
  activeMode.value = mode
  registration.value = null
  await nextTick()
  formContent.value?.querySelector<HTMLInputElement>('input')?.focus({ preventScroll: true })
}

const updateLoading = (value: boolean) => { loading.value = value }
const handleLoginSuccess = (profile: UserProfile) => { emit('login-success', profile) }
const handleRegisterSuccess = (result: APIRegister['response']) => {
  registration.value = result?.activation_email_sent === false ? 'unsent' : 'sent'
}

defineExpose({
  switchToLoginTab: () => setActiveMode('login'),
  switchToSignInTabTrigger: () => setActiveMode('login'),
})
</script>
