<script setup lang="ts">
import { computed } from 'vue'
import type { GitDiff } from '@/lib/git'
import { diffRows } from '@/lib/gitDiff'
import { checkedLines, nextPartialFocus, type PartialSelection } from '@/lib/gitPartial'

/** 仅工作台改动页提供选择模型。历史、搁置、冲突及确认中的差异继续只读。 */
const props = defineProps<{ diff: GitDiff; selection?: PartialSelection }>()
/** 只交付行位置，不能从通用预览直接调用写入。 */
const emit = defineEmits<{
  /** 点选块头或正文的增删行。 */ toggle: [index: number]
  /** 鼠标或键盘移入的当前选择入口。 */ focusRow: [index: number]
  /** 键盘请求核对选择。 */ review: []
  /** 清除选择并退出当前操作。 */ cancel: []
}>()
/** Git 返回的原文始终由 Vue 转义，行号只作为附加信息展示。 */
const rows = computed(() => props.selection?.rows ?? diffRows(props.diff))
/** 核对时只列原补丁中选中的增删行，不重新拼补丁或推算反向应用后的文件行号。 */
const picking = computed(() => props.selection && !props.selection.readonly)
/** 在脚本中取一次控制项与混合状态，模板中的上下文行只留下对齐空位。 */
const display = computed(() => {
  const state = props.selection
  return rows.value?.flatMap((row, index) => {
    const picked = state?.selected.has(index)
    if (state?.readonly && !picked) return []
    const control = state?.controls.get(index)
    const checked = state && control && checkedLines(control.lines, state.selected)
    return [{ row, index, picked, control, checked }]
  })
})

/** 复选框原生处理空格和 Tab。回车只选中行，Ctrl+回车最多打开预览。 */
function navigate(event: KeyboardEvent, index: number) {
  if (!props.selection || event.isComposing || event.altKey || event.metaKey) return
  const target = nextPartialFocus(props.selection.controls, index, event.key)
  if (target !== undefined) {
    const view = (event.currentTarget as HTMLElement).closest('.diff-view')
    view?.querySelector<HTMLInputElement>('[data-pick="' + target + '"]')?.focus()
  } else if (event.key === 'Escape') emit('cancel')
  else if (event.key === 'Enter') {
    if (!event.repeat) {
      if (event.ctrlKey) emit('review')
      else emit('toggle', index)
    }
  } else return
  event.preventDefault()
  event.stopPropagation()
}
</script>

<template>
  <p v-if="diff.kind !== 'patch' && diff.kind !== 'text'" class="diff-notice" role="status">{{ diff.content }}</p>
  <p v-else-if="!diff.content" class="diff-notice" role="status">{{ diff.kind === 'text' ? '这是一个空文件。' : '当前没有可显示的差异。' }}</p>
  <div v-else class="diff-view" :tabindex="picking ? undefined : 0" aria-label="文件内容，可滚动">
    <pre v-if="display"><code><span
      v-for="({ row, index, control, checked, picked }, i) in display" :key="index"
      :class="['d-line', row.kind, { picking, picked }]"><span v-if="picking" class="pick"><input
        v-if="control" type="checkbox" :data-pick="index" :tabindex="selection?.focus === index ? 0 : -1"
        :aria-label="control.label" :title="control.label" :checked="checked === true" :indeterminate="checked === 'mixed'"
        @focus="emit('focusRow', index)" @change="emit('toggle', index)" @keydown="navigate($event, index)"
      /></span><span class="ln" aria-hidden="true">{{ row.number }}</span><span>{{ row.text }}{{ i + 1 === display.length ? '' : '\n' }}</span></span></code></pre>
    <pre v-else class="plain">{{ diff.content }}</pre>
  </div>
</template>

<style scoped>
.diff-notice { display: grid; flex: 1; align-content: center; margin: 0; padding: 18px; color: var(--ink-2); text-align: center; overflow-wrap: anywhere; white-space: pre-wrap; }
.diff-view { font-family: "Cascadia Code", Consolas, monospace; }
.diff-view:focus-visible { outline-offset: -2px; }
.diff-view pre, .diff-view code { display: block; margin: 0; min-width: max-content; font: inherit; tab-size: 4; }
.d-line { grid-template-columns: 6ch minmax(0, 1fr); }
.d-line.picking { grid-template-columns: 22px 6ch minmax(0, 1fr); }
.pick { display: grid; place-items: center; user-select: none; }
.pick input { margin: 0; cursor: pointer; accent-color: var(--focus); }
.d-line.picked { box-shadow: inset 3px 0 var(--focus); }
.d-line:focus-within { outline: 1px solid var(--focus); outline-offset: -1px; }
.plain { padding: 6px 12px; }
</style>
