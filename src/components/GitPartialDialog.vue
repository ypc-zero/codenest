<script setup lang="ts">
import { ref } from 'vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { PartialReview } from '@/composables/useGitPartial'
import type { DiscardReview } from '@/lib/gitDiscard'
import GitDiffPreview from './GitDiffPreview.vue'

/** 暂存只列出原选区。丢弃和还原单独显示实际覆盖补丁，读取中不提供确认按钮。 */
defineProps<{
  /** 仅等待丢弃或还原的原生预览时为空。 */ review: PartialReview | DiscardReview | undefined
  /** 工作区选区的行数或整文件说明，仅作为标题提示，不参与写入。 */ scope?: string
}>()
/** 关闭和取消均返回选区，只有主动确认才把本次回执交还工作台。 */
defineEmits<{
  /** 返回选择模式。 */ cancel: []
  /** 在工作台检查回执身份后才提交。 */ confirm: [review: PartialReview]
  /** 独立事件防止覆盖磁盘文件与暂存操作互相替代。 */ confirmDiscard: [review: DiscardReview]
  /** 交由当前工作台判断能否将焦点交还选择入口。 */ restoreFocus: []
}>()
/** 默认聚焦取消，防止连续按回车越过核对步骤。 */
const cancelButton = ref<HTMLButtonElement>()
</script>

<template>
  <Dialog :open="true" @update:open="!$event && $emit('cancel')">
    <DialogContent class="partial-dialog" :show-close-button="false" :data-discard-dialog="!review || 'restore' in review || undefined"
      @open-auto-focus.prevent="cancelButton?.focus({ preventScroll: true })"
      @close-auto-focus.prevent="$emit('restoreFocus')" @keydown.enter.capture="$event.repeat && $event.preventDefault()">
      <template v-if="!review">
        <DialogTitle class="title">正在核对工作区文件…</DialogTitle>
        <DialogDescription class="description">正在读取写入前后的差异，尚未覆盖磁盘文件。</DialogDescription>
      </template>
      <template v-else-if="'restore' in review">
        <DialogTitle class="title">{{ review.restore ? '还原丢弃前的文件' : '丢弃未暂存改动 · ' + scope }}</DialogTitle>
        <DialogDescription class="description">
          确认后将覆盖磁盘上的这个工作区文件，{{ review.restore ? '恢复备份时的完整内容' : '仅撤销所选改动，保留未选行' }}。暂存区保持不变。
        </DialogDescription>
        <dl tabindex="0">
          <dt>工作树</dt><dd class="mono"><bdi>{{ review.root }}</bdi></dd>
          <dt>文件</dt><dd class="mono"><bdi>{{ review.path }}</bdi></dd>
          <dt>明文备份</dt><dd class="mono"><bdi>{{ review.backup }}</bdi></dd>
        </dl>
        <strong>当前磁盘 {{ review.beforeSize }} B → {{ review.restore ? '还原' : '丢弃' }}后 {{ review.afterSize }} B</strong>
        <section class="git-diff-col" aria-label="磁盘写入前后差异">
          <GitDiffPreview :diff="review.diff" />
        </section>
        <p class="risk">{{ review.restore ? '将按这份明文备份还原整个文件。' : '丢弃前将明文备份整个文件，可能包含敏感信息。' }}请先保存编辑器内容。文件或仓库状态变化后，应用可能拒绝还原，请保留备份路径。</p>
      </template>
      <template v-else>
        <DialogTitle class="title">{{ review.removing ? '取消暂存所选行' : '暂存所选行' }} · {{ review.selection.selected.size }} 行</DialogTitle>
        <p class="path mono" tabindex="0"><bdi>{{ review.path }}</bdi></p>
        <DialogDescription class="description">
          仅列出原差异中选中的行。{{ review.removing ? '下列改动将从暂存区撤回。' : '下列改动将加入暂存区。' }}工作区文件和未选行保持不变。
        </DialogDescription>
        <section class="git-diff-col" aria-label="所选改动">
          <GitDiffPreview :diff="review.diff" :selection="review.selection" />
        </section>
      </template>
      <footer>
        <button ref="cancelButton" type="button" class="btn" data-review-cancel @click="$emit('cancel')">{{ review && 'selection' in review ? '返回选择' : '取消' }}</button>
        <button v-if="review && 'restore' in review" type="button" class="btn danger"
          :data-discard-confirm="review.restore ? 'restore' : 'discard'" @click="$emit('confirmDiscard', review)">
          {{ review.restore ? '确认还原' : '确认丢弃' }}
        </button>
        <button v-else-if="review" type="button" class="btn primary" @click="$emit('confirm', review)">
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
dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 3px 12px; padding: 7px 10px;
  max-height: 22vh; overflow: auto; background: var(--island-alt); }
dt { color: var(--ink-2); }
dd { white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
.risk { color: var(--warn-ink); }
.git-diff-col { min-height: 80px; max-height: 55vh; border-block: 1px solid var(--line); user-select: text; }
footer { display: flex; justify-content: flex-end; gap: 8px; }
</style>
