<script setup lang="ts">
import { computed } from 'vue'
import { LoaderCircle, RefreshCw, X } from '@lucide/vue'
import { cancelScan, lastScan, scan, scanBusy, scanCancelling, scanSyncing } from '@/composables/useWorkspace'

/** 两个扫描入口共享状态和取消操作，只有项目来源设置可以回顾上次结果。 */
const props = defineProps<{
  /** 展开侧栏显示紧凑进度，窄轨只留图标，设置页提供文字操作和最近一次扫描详情。 */
  placement: 'dock' | 'rail' | 'settings'
}>()
/** 当前任务优先，杜绝把上次扫描的统计误认为正在遍历的新来源。 */
const summary = computed(() => props.placement === 'settings' && !scanBusy.value ? lastScan.value : null)
/** 运行中使用原生进度，完成后使用本次会话保留的终态计数。 */
const counts = computed(() => summary.value ?? scan.value)
/** 完成时标注发起范围，清单更新期间不再显示最后遍历的单个来源。 */
const source = computed(() => summary.value?.scope ?? (scanSyncing.value ? '' : scan.value.source))
/** 取消是请求状态，只有收到终态才能显示已取消。 */
const status = computed(() => {
  if (scanSyncing.value) return '正在更新项目清单…'
  if (scanCancelling.value) return '正在取消…'
  if (!summary.value) return '正在扫描'
  if (summary.value.cancelled) return '已取消'
  return summary.value.error || summary.value.failed ? '已完成，有失败项' : '已完成'
})
/** 取消请求提交后，按钮名称与可见状态保持一致，窄轨也能通过提示获知进展。 */
const cancelLabel = computed(() => scanCancelling.value ? status.value : '取消扫描')
</script>

<template>
  <div :class="[placement === 'rail' ? 'scan-rail' : 'scan-card', { 'scan-summary': summary, 'scan-settings': placement === 'settings' }]"
    :role="summary ? 'group' : undefined" :aria-label="summary ? '最近一次扫描' : undefined">
    <div class="scan-top">
      <!-- 仅播报阶段和来源，避免每次更新计数都打断屏幕阅读器。 -->
      <div :class="placement === 'rail' ? 'sr-only' : 'scan-heading'" :role="summary ? undefined : 'status'">
        <strong v-if="summary">最近一次扫描</strong>
        <span :class="{ 'tag': summary, 'warn': summary?.cancelled }">{{ status }}</span>
        <bdi v-if="source" class="truncate" :title="source">{{ source }}</bdi>
      </div>
      <button v-if="scan.running" type="button" class="btn xs" :class="{ 'ghost icon': placement !== 'settings' || scanCancelling }"
        :title="cancelLabel" :aria-label="cancelLabel" :disabled="scanCancelling" @click="cancelScan">
        <LoaderCircle v-if="scanCancelling" class="ic ic-sm animate-spin" aria-hidden="true" />
        <template v-else>
          <X class="ic ic-sm" aria-hidden="true" /><span v-if="placement === 'settings'">取消扫描</span>
        </template>
      </button>
      <span v-else-if="scanSyncing" class="scan-sync" :title="status" aria-hidden="true">
        <RefreshCw class="ic ic-sm animate-spin" />
      </span>
    </div>
    <div v-if="placement !== 'rail'" class="scan-meta">
      <span>已遍历 {{ counts.processed }}</span><span>新增 {{ counts.added }}</span><span>已有 {{ counts.existing }}</span>
      <span>跳过 {{ counts.skipped }}</span><span :class="{ 'scan-error': counts.failed }">失败 {{ counts.failed }}</span>
    </div>
    <details v-if="summary && (summary.syncError || summary.error)" class="scan-error">
      <summary>{{ summary.syncError ? '项目清单未更新，查看详情' : '查看扫描错误' }}</summary>
      <p v-if="summary.syncError">{{ summary.syncError }}</p>
      <p v-if="summary.error">{{ summary.error }}</p>
    </details>
  </div>
</template>

<style scoped>
/* 窄轨只有一个固定大小的操作位，长来源名和计数不占用横向空间。 */
.scan-rail, .scan-sync { display:grid; place-items:center; width:22px; height:22px; }
.scan-card { flex:none; min-width:0; }
.scan-heading, .scan-top { gap:6px; }
.scan-heading { display:flex; align-items:center; min-width:0; }
.scan-heading > :is(strong, span), .scan-top > button { flex:none; }
.scan-heading bdi { min-width:0; color:var(--ink-2); font-weight:400; }
.scan-top > button:disabled { opacity:1; }
/* 每个标签与数值一起换行，兼容极致密度、长计数和窄窗设置。 */
.scan-meta { display:flex; flex-wrap:wrap; gap:2px 9px; color:var(--ink-2); }
.scan-meta span { overflow-wrap:anywhere; }
.scan-settings { padding:var(--set-py) 12px; border-radius:var(--r-card); }
/* 从长列表下方发起单个来源扫描时，取消入口跟随滚动区域，结束后摘要随列表滚动。 */
.scan-settings:not(.scan-summary) { position:sticky; top:0; z-index:1; }
.scan-settings .scan-heading { font-size:12px; }
.scan-settings .scan-meta { font-size:11.5px; column-gap:14px; }
.scan-summary .scan-heading { flex-wrap:wrap; }
.scan-error { color:var(--danger-ink); overflow-wrap:anywhere; }
.scan-error summary { cursor:pointer; width:fit-content; }
.scan-error summary:focus-visible { outline:2px solid var(--focus); outline-offset:1px; }
.scan-error p { margin-top:4px; user-select:text; }
</style>
