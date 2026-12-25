<template>
  <form @submit.prevent="handleLogin" class="space-y-5" novalidate>
    <CustomInput
      :id="`${idPrefix}login-username`"
      label="用户名"
      v-model="formData.username"
      placeholder="请输入用户名"
      required
      autocomplete="username"
      :disabled="loading"
      :loading="loading"
      :error="errors.username"
    />

    <CustomInput
      :id="`${idPrefix}login-password`"
      label="密码"
      v-model="formData.password"
      placeholder="请输入密码"
      type="password"
      required
      autocomplete="current-password"
      :disabled="loading"
      :loading="loading"
      :error="errors.password"
    >
      <template #label-action>
        <button
          type="button"
          class="shrink-0 rounded-sm text-xs leading-4 text-zinc-500 transition-colors hover:text-zinc-950 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:opacity-50"
          :disabled="loading"
          @click="goToForgotPassword"
        >
          忘记密码？
        </button>
      </template>
    </CustomInput>

    <div
      v-if="activationMessage"
      class="space-y-2 rounded-lg border border-zinc-200 p-4 text-sm text-zinc-700"
    >
      <p role="status">{{ activationMessage }}</p>
      <button
        v-if="canResend"
        type="button"
        class="rounded-sm font-medium text-zinc-950 underline underline-offset-4 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 disabled:opacity-50"
        :disabled="loading || cooldown > 0"
        @click="resendActivation"
      >
        {{ resending ? '正在发送…' : cooldown ? `${cooldown} 秒后可重新发送` : '重新发送激活邮件' }}
      </button>
    </div>

    <div
      v-if="errors.general"
      role="alert"
      aria-live="polite"
      class="grid grid-cols-[1rem_1fr] items-start gap-x-3 gap-y-1 rounded-lg border border-red-200 bg-white p-4 text-sm text-red-700"
    >
      <CircleAlert class="mt-0.5 h-4 w-4" aria-hidden="true" />
      <p class="font-medium leading-5">登录失败</p>
      <p class="col-start-2 whitespace-pre-line leading-5">{{ errors.general }}</p>
    </div>

    <button
      type="submit"
      class="inline-flex h-10 w-full items-center justify-center gap-2 rounded-md bg-zinc-950 px-4 text-sm font-medium text-white shadow-sm transition-colors hover:bg-zinc-800 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-zinc-400 focus-visible:ring-offset-2 disabled:cursor-wait disabled:opacity-50"
      :disabled="loading"
    >
      <LoaderCircle v-if="loading" class="h-4 w-4 animate-spin" aria-hidden="true" />
      {{ loading && !resending ? '登录中…' : '登录' }}
    </button>
  </form>
</template>

<script lang="ts" setup>
import { reactive, ref, watch } from 'vue';
import { useRouter } from 'vue-router';
import CustomInput from './CustomInput.vue';
import { CircleAlert, LoaderCircle } from 'lucide-vue-next'
import { api } from '@/lib/requests';
import { useResendCooldown } from '@/lib/useResendCooldown'

const props = withDefaults(defineProps<{
  loading: boolean
  idPrefix?: string
}>(), { idPrefix: '' });

const emit = defineEmits(['login-success', 'update:loading','close-modal']);

const router = useRouter();
const submitting = ref(false);

const formData = reactive({
  username: '',
  password: ''
});

const errors = reactive({
  username: '',
  password: '',
  general: ''
});

const activationMessage = ref('');
const canResend = ref(false);
const resending = ref(false);
const { remaining: cooldown, start: startCooldown, clear: clearCooldown } = useResendCooldown()
watch(cooldown, seconds => {
  if (seconds === 0 && canResend.value) activationMessage.value = '现在可以重新发送激活邮件。'
})

const clearActivation = () => {
  activationMessage.value = '';
  canResend.value = false;
  clearCooldown()
};
watch(formData, clearActivation);
watch(() => formData.username, value => {
  if (value.trim() && errors.username === '请输入用户名') errors.username = '';
});
watch(() => formData.password, value => {
  if (value && errors.password === '请输入密码') errors.password = '';
});

const resendActivation = async () => {
  if (!canResend.value || props.loading || resending.value || submitting.value || cooldown.value) return;
  resending.value = true;
  emit('update:loading', true);
  try {
    const { status, errors: apiErrors, retryAfter } = await api.post({
      url: '/api/user/active/',
      query: { ...formData },
    });
    if (status === 200 || status === 204) {
      canResend.value = false;
      activationMessage.value = status === 204
        ? '账号已激活，可以直接登录。'
        : '激活邮件已发送，请查收并点击邮件中的链接。';
    } else if (status === 429) {
      activationMessage.value = '发送过于频繁，请稍后重试。';
      startCooldown(retryAfter)
    } else {
      if (status === 401) canResend.value = false;
      activationMessage.value = apiErrors?.[0]?.err_msg || '邮件发送失败，请稍后重试。';
    }
  } catch {
    activationMessage.value = '无法发送激活邮件，请检查网络后重试。';
  } finally {
    resending.value = false;
    emit('update:loading', false);
  }
};

const validateForm = () => {
  clearActivation();
  let isValid = true;

  // Reset errors
  errors.username = '';
  errors.password = '';
  errors.general = '';

  if (!formData.username.trim()) {
    errors.username = '请输入用户名';
    isValid = false;
  }

  if (!formData.password) {
    errors.password = '请输入密码';
    isValid = false;
  }

  return isValid;
};

const handleLogin = async () => {
  if (props.loading || submitting.value || resending.value) return;
  if (!validateForm()) return;
  submitting.value = true;
  emit('update:loading', true);

  try {
    const { status, data, content, errors: apiErrors } = await api.post({
      url: '/api/user/login/',
      query: {
        username: formData.username,
        password: formData.password,
      },
    });

    if (!status.toString().startsWith('2')) {
      let displayedError = false;
      for (const error of apiErrors || []) {
        if (status === 403 && error.field === 'user' && error.err_code === 'not_active') {
          activationMessage.value = '账号尚未激活，请点击注册邮件中的激活链接。';
          canResend.value = true;
        } else if (error.field === 'user') {
          errors.username = error.err_msg;
        } else if (error.field === 'password') {
          errors.password = error.err_msg;
        } else if (error.field === 'credentials') {
          errors.general = error.err_msg;
        } else {
          errors.general = error.err_msg;
        }
        displayedError = true;
      }

      if (!displayedError) {
        errors.general = status === 403
          ? '登录请求未通过安全校验，请刷新页面后重试'
          : data?.message || '登录失败，请稍后重试';
      }
    } else {
      emit('login-success', content);
    }
  } catch (e) {
    if (e instanceof Error) {
      errors.general = '网络错误，请重试或联系管理员\n' + e.message;
    }
    console.error(e);
  } finally {
    submitting.value = false;
    emit('update:loading', false);
  }
};

const goToForgotPassword = () => {
  emit('close-modal');
  router.push({ name: 'forgetPassword' })
}
</script>
