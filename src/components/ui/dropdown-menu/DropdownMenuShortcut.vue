<script setup lang="ts">
/** shadcn-vue 基础组件：复用 Reka UI 的键盘、焦点及无障碍行为，通过语义颜色适配桌面主题。 */
import type { HTMLAttributes } from "vue"
import { cn } from "cn"

const props = defineProps<{
  class?: HTMLAttributes["class"]
}>()
</script>

<template>
  <span
    data-slot="dropdown-menu-shortcut"
    :class="cn('text-muted-foreground ml-auto text-xs tracking-widest', props.class)"
  >
    <slot />
  </span>
</template>

