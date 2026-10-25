<script setup lang="ts">
/** shadcn-vue 基础组件：复用 Reka UI 的键盘、焦点及无障碍行为，通过语义颜色适配桌面主题。 */
import type { DialogCloseProps } from "reka-ui"
import { DialogClose } from "reka-ui"

const props = defineProps<DialogCloseProps>()
</script>

<template>
  <DialogClose
    data-slot="dialog-close"
    v-bind="props"
  >
    <slot />
  </DialogClose>
</template>

