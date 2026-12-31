<script setup lang="ts">
import { ref } from 'vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { PartialReview } from '@/composables/useGitPartial'
import GitDiffPreview from './GitDiffPreview.vue'

/** 弹窗只展示原始选区，不接收或构造令牌。 */
defineProps<{ review: PartialReview }>()
/** 关闭和取消均返回选区，只有主动确认才把本次回执交还工作台。 */
defineEmits<{
  /** 返回选择模式。 */ cancel: []
  /** 在工作台检查回执身份后才提交。 */ confirm: [review: PartialReview]
  /** 交由当前工作台判断能否将焦点交还选择入口。 */ restoreFocus: []
}>()
/** 默认聚焦取消，防止连续按回车越过核对步骤。 */
const cancelButton = ref<HTMLButtonElement>()
</script>

<template>
  <Dialog :open="true" @update:open="!$event && $emit('cancel')">
    <DialogContent class="partial-dialog" :show-close-button="false"
      @open-auto-focus.prevent="cancelButton?.focus({ preventScroll: true })"
      @close-auto-focus.prevent="$emit('restoreFocus')" @keydown.enter.capture="$event.repeat && $event.preventDefault()">
      <DialogTitle class="title">{{ review.removing ? '取消暂存所选行' : '暂存所选行' }} · {{ review.selection.selected.size }} 行</DialogTitle>
      <p class="path mono" tabindex="0"><bdi>{{ review.path }}</bdi></p>
      <DialogDescription class="description">
        仅列出原差异中选中的行。{{ review.removing ? '下列改动将从暂存区撤回。' : '下列改动将加入暂存区。' }}工作区文件和未选行保持不变。
      </DialogDescription>
      <section class="git-diff-col" aria-label="所选改动">
        <GitDiffPreview :diff="review.diff" :selection="review.selection" />
      </section>
      <footer>
        <button ref="cancelButton" type="button" class="btn" @click="$emit('cancel')">返回选择</button>
        <button type="button" class="btn primary" @click="$emit('confirm', review)">
          {{ review.removing ? '确认取消暂存' : '确认暂存' }}
        </button>
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 允许长路径和大量非连续行独立滚动，确保返回选择与确认始终可达。 */
:global(.partial-dialog[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 8px; padding: 14px; color: var(--ink); overflow: auto;
  width: min(760px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 32px); font-size: 12px;
}
.title { font-size: 14px; font-weight: 600; }
.path { overflow-wrap: anywhere; white-space: pre-wrap; max-height: 15vh; overflow: auto; user-select: text; }
.description { color: var(--ink-2); font-size: inherit; }
.git-diff-col { min-height: 80px; max-height: 55vh; border-block: 1px solid var(--line); user-select: text; }
footer { display: flex; justify-content: flex-end; gap: 8px; }
</style>
