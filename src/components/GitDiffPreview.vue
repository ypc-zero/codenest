<script setup lang="ts">
import { computed } from 'vue'
import type { GitDiff } from '@/lib/git'
import { diffRows } from '@/lib/gitDiff'

/** 工作树差异与历史差异共用的只读预览。 */
const props = defineProps<{ diff: GitDiff }>()
/** Git 返回的原文始终由 Vue 转义，行号只作为附加信息展示。 */
const rows = computed(() => diffRows(props.diff))
</script>

<template>
  <p v-if="diff.kind !== 'patch' && diff.kind !== 'text'" class="diff-notice" role="status">{{ diff.content }}</p>
  <p v-else-if="!diff.content" class="diff-notice" role="status">{{ diff.kind === 'text' ? '这是一个空文件。' : '当前没有可显示的差异。' }}</p>
  <div v-else class="diff-view" tabindex="0" aria-label="文件内容，可滚动">
    <pre v-if="rows"><code><span v-for="(row, i) in rows" :key="i" :class="['d-line', row.kind]"><span class="ln" aria-hidden="true">{{ row.number }}</span><span>{{ row.text }}{{ i + 1 === rows.length ? '' : '\n' }}</span></span></code></pre>
    <pre v-else class="plain">{{ diff.content }}</pre>
  </div>
</template>

<style scoped>
.diff-notice { display: grid; flex: 1; align-content: center; margin: 0; padding: 18px; color: var(--ink-2); text-align: center; overflow-wrap: anywhere; white-space: pre-wrap; }
.diff-view { font-family: "Cascadia Code", Consolas, monospace; }
.diff-view:focus-visible { outline-offset: -2px; }
.diff-view pre, .diff-view code { display: block; margin: 0; min-width: max-content; font: inherit; tab-size: 4; }
.d-line { grid-template-columns: 6ch minmax(0, 1fr); }
.plain { padding: 6px 12px; }
</style>
