<template>
  <span v-if="address && !address.includes('/')" class="break-normal text-xs leading-5 text-zinc-600 [overflow-wrap:anywhere]">
    <span v-if="region" class="sr-only">归属地 </span>{{ region || '归属地未知' }}
    <span aria-hidden="true"> · </span>
    <span v-if="isp" class="sr-only">运营商 </span>{{ isp || '运营商未知' }}
  </span>
</template>

<script setup lang="ts">
import { computed } from 'vue'
import type { IpLocations } from '@/types/api/resourceTools'

const props = defineProps<{ address?: string | null; locations?: IpLocations }>()
const location = computed(() => props.address ? props.locations?.[props.address] : undefined)
const region = computed(() => location.value?.region?.trim())
const isp = computed(() => location.value?.isp?.trim())
</script>
