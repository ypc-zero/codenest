<script setup lang="ts">
import { ref } from 'vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { ConflictReview } from '@/lib/gitConflictWrite'
import GitDiffPreview from './GitDiffPreview.vue'

/** 只展示本次回执，确认时原样交还工作台核对身份，不在弹窗内发起写入。 */
defineProps<{
  /** 当前文件的核对结果，随父级撤销或消费立即卸载。 */ review: ConflictReview
}>()
/** 取消与确认走不同事件，关闭、Esc 和外部点击一律不提交。 */
defineEmits<{
  /** 撤销本次待确认差异。 */ cancel: []
  /** 用户主动确认当前所见的差异。 */ confirm: [review: ConflictReview]
  /** 由工作台检查当前页面后再恢复入口焦点。 */ restoreFocus: []
}>()
/** 默认聚焦安全操作，避免按住回车从查看直接进入写入。 */
const cancelButton = ref<HTMLButtonElement>()
</script>

<template>
  <Dialog :open="true" @update:open="!$event && $emit('cancel')">
    <DialogContent class="conflict-write-dialog" :show-close-button="false"
      @open-auto-focus.prevent="cancelButton?.focus({ preventScroll: true })"
      @close-auto-focus.prevent="$emit('restoreFocus')" @keydown.enter.capture="$event.repeat && $event.preventDefault()">
      <header>
        <DialogTitle class="title">{{ review.restore ? '核对还原差异' : '核对写回差异' }}</DialogTitle>
        <span class="tag">未合并</span>
        <span class="size mono">{{ review.beforeSize }} B → {{ review.afterSize }} B</span>
      </header>
      <DialogDescription class="description">
        确认后只改写下方这一个工作区文件，{{ review.restore ? '恢复写回前的原件' : '使用本次试选结果' }}。
        不自动暂存，文件仍未合并。
      </DialogDescription>
      <dl tabindex="0">
        <dt>工作树</dt><dd class="mono"><bdi>{{ review.root }}</bdi></dd>
        <dt>文件</dt><dd class="mono"><bdi>{{ review.path }}</bdi></dd>
        <dt>明文备份</dt><dd class="mono"><bdi>{{ review.backup }}</bdi></dd>
      </dl>
      <section class="git-diff-col" :aria-label="review.restore ? '还原差异' : '写回差异'">
        <GitDiffPreview :diff="review.diff" />
      </section>
      <p class="risk">写回前的原件另以明文保存在 Git 管理目录，可能包含敏感信息。原位写入不具备断电原子性，断电可能导致文件不完整。</p>
      <footer>
        <button ref="cancelButton" type="button" class="btn" @click="$emit('cancel')">取消</button>
        <button type="button" class="btn primary" :data-conflict-confirm="review.restore ? 'restore' : 'write'"
          @click="$emit('confirm', review)">{{ review.restore ? '确认还原原件' : '确认写回' }}</button>
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 路径和补丁独立滚动，长文件名不能将安全提示或取消按钮挤出窗口。 */
:global(.conflict-write-dialog[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 0; padding: 0; color: var(--ink); overflow: auto;
  width: min(860px, calc(100vw - 32px)); max-width: none; height: min(600px, calc(100vh - 32px));
  font-size: 12px; line-height: 1.55;
}
header, footer { display: flex; flex: none; align-items: center; gap: 8px; padding: 10px 14px; }
.title { font-size: 14px; font-weight: 600; }
.size { margin-left: auto; color: var(--ink-2); }
.description { padding: 0 14px 9px; color: var(--ink); }
dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 4px 12px; max-height: 28%; overflow: auto;
  padding: 8px 14px; border-block: 1px solid var(--line); background: var(--island-alt); }
dt { color: var(--ink-2); }
dd { white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
.git-diff-col { flex: 1; min-height: 110px; user-select: text; }
.risk { padding: 8px 14px; color: var(--warn-ink); border-top: 1px solid var(--line); }
footer { justify-content: flex-end; padding-top: 2px; }
</style>
