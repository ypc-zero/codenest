<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { Files, RefreshCw, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { useGitMergeRecovery } from '@/composables/useGitMergeRecovery'
import type { RecoveryFile, MergeRecovery } from '@/lib/gitMergeRecovery'
import { previewGit } from '@/lib/git'
import GitDiffPreview from './GitDiffPreview.vue'

/** 每个工作台独享的控制器，弹窗不缓存文件内容或核对令牌。 */
const props = defineProps<{ state: ReturnType<typeof useGitMergeRecovery> }>()
/** 由工作台确认触发按钮仍在可见标签中，再恢复焦点。 */
const emit = defineEmits<{ restoreFocus: [] }>()
const { opened, report, selected, diff, ready, reading, comparing, problem, inspect, select, close } = props.state
/** 以备份为起点描述方向，双方缺失不标成文件相同。 */
const statuses: Record<RecoveryFile['status'], string> = {
  same: '相同', changed: '已修改', added: '已新增', removed: '已删除', absent: '双方缺失',
}
/** 仅说明索引字节，不能据此推断暂存内容或合并结果。 */
const indexLabels: Record<MergeRecovery['indexStatus'], string> = {
  same: '字节相同', changed: '字节不同', missing: '实际索引缺失',
}
/** 等待请求或发生错误时始终保留可达的关闭操作。 */
const dismiss = ref<HTMLButtonElement>()

/** 区分空文件与缺失，显示精确字节数，避免舍入掩盖细微差异。 */
function bytes(size: number | null) {
  return size === null ? '缺失' : size.toLocaleString('zh-CN') + ' B'
}

/** 等待面板更新，避免已关闭的弹窗重新获取焦点。 */
async function focusPanel() {
  await nextTick()
  if (opened.value) dismiss.value?.focus({ preventScroll: true })
}
watch([reading, problem], focusPanel)
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && close()">
    <DialogContent class="recovery-dialog" :show-close-button="false"
      @open-auto-focus.prevent="focusPanel" @close-auto-focus.prevent="!opened && emit('restoreFocus')"
      @escape-key-down="$event.isComposing && $event.preventDefault()">
      <header>
        <Files class="ic" />
        <DialogTitle class="title">核对合并备份</DialogTitle>
        <span class="tag outline">{{ previewGit ? '只读演示' : '只读核对' }}</span>
        <button ref="dismiss" type="button" class="btn ghost xs icon" aria-label="关闭备份核对" @click="close">
          <X class="ic ic-sm" />
        </button>
      </header>
      <DialogDescription class="description">仅核对清单结构，不能证明备份来源。请先另行保全当前编辑和未跟踪文件。</DialogDescription>
      <p v-if="reading" role="status" class="message">正在核对备份与当前工作树…</p>
      <p v-else-if="problem" role="alert" class="message">{{ problem }}</p>
      <template v-else-if="report">
        <dl class="summary" tabindex="0">
          <dt>工作树</dt><dd class="mono root">{{ report.root }}</dd>
          <dt>原本地提交</dt><dd class="mono">{{ report.head }}</dd>
          <dt>合入端提交</dt><dd class="mono">{{ report.target }}</dd>
          <dt>拟写入提交</dt><dd class="mono">{{ report.commit }}</dd>
          <dt>实际 HEAD</dt><dd class="mono">{{ report.currentHead ?? '无法确定' }}</dd>
          <dt>原索引 → 实际索引</dt>
          <dd :class="{ attention: report.indexStatus !== 'same' }">{{ indexLabels[report.indexStatus] }}</dd>
        </dl>
        <div v-if="report.files.length" class="comparison">
          <section class="files" aria-label="清单文件">
            <h3>清单文件 <span class="tab-num">{{ report.files.length }}</span><span>备份 → 当前</span></h3>
            <div class="list">
              <button v-for="file in report.files" :key="file.path" type="button" :title="file.path"
                :aria-pressed="file === selected" :disabled="!ready" @click="select(file)">
                <bdi class="mono">{{ file.path }}</bdi>
                <span :class="{ attention: file.status !== 'same' }">{{ statuses[file.status] }}</span>
                <small class="tab-num">{{ bytes(file.before) }} → {{ bytes(file.current) }}</small>
              </button>
            </div>
          </section>
          <section class="git-diff-col" aria-label="备份到当前的差异">
            <h3>备份 → 当前<bdi v-if="selected" class="mono" tabindex="0">{{ selected.path }}</bdi></h3>
            <p v-if="comparing" role="status" class="message">正在读取差异…</p>
            <GitDiffPreview v-else-if="diff" :key="selected?.path" :diff="diff" />
            <p v-else class="message">选择清单中的文件，查看备份到当前的差异。</p>
          </section>
        </div>
        <p v-else class="message">清单中没有文件记录。</p>
      </template>
      <footer>
        <span>不会恢复文件或修改源备份。</span>
        <button type="button" class="btn" :disabled="!ready" @click="inspect">
          <RefreshCw class="ic ic-sm" />重新核对
        </button>
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 复用工作台暖纸色板，Portal 的外层单独限定尺寸，避免影响其他弹窗。 */
:global(.recovery-dialog[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 0; padding: 0; overflow: hidden; color: var(--ink);
  width: min(894px, calc(100vw - 32px)); max-width: none; height: min(536px, calc(100vh - 32px));
  max-height: calc(100vh - 32px); font-size: 12px; line-height: 1.5;
}
header, footer, h3 { display: flex; align-items: center; gap: 8px; flex: none; padding: 9px 14px; }
.title { font-size: 14px; font-weight: 600; }
header .tag, footer span { margin-right: auto; }
.description, .summary dt, .message, small, footer span { color: var(--ink-2); font-size: 12px; }
.description { margin: 0; padding: 0 14px 9px; }
.summary, .message, .git-diff-col { user-select: text; overflow-wrap: anywhere; }
.summary {
  display: grid; grid-template-columns: max-content minmax(0, 1fr) max-content minmax(0, 1fr);
  gap: 4px 10px; padding: 10px 14px; border-top: 1px solid var(--line); overflow: auto; max-height: 40%;
}
.summary dd, bdi, .message { white-space: pre-wrap; }
.summary .root { grid-column: 2 / -1; }
.summary .mono, .mono, small { font-size: 11.5px; }
.attention { color: var(--warn-ink); }
.comparison { display: grid; grid-template-columns: 33% minmax(0, 1fr); flex: 1; min-height: 0; }
.files { display: flex; flex-direction: column; min-height: 0; border-right: 1px solid var(--line); }
.list { overflow: auto; }
h3, footer { background: var(--island-alt); border-top: 1px solid var(--line); }
h3 { padding: 5px 12px; border-bottom: 1px solid var(--line); font-weight: 550; white-space: nowrap; }
h3 span:last-child { margin-left: auto; color: var(--ink-2); font-weight: 400; }
h3 bdi { overflow: auto; max-height: 3em; overflow-wrap: anywhere; font-weight: 400; }
.list button {
  width: 100%; display: grid; grid-template-columns: minmax(0, 1fr) auto; gap: 2px 8px; text-align: left;
  padding: 7px 12px; border-bottom: 1px solid var(--line); overflow-wrap: anywhere;
}
.list small { grid-column: 1 / -1; }
.list button:hover { background: var(--hover); }
.list button[aria-pressed="true"] { background: var(--sel-bg); box-shadow: inset 3px 0 var(--accent); }
.list button:focus-visible, .summary:focus-visible { outline-offset: -2px; }
.message { flex: 1; align-content: center; text-align: center; padding: 16px; overflow: auto; }
.message[role="alert"] { color: var(--danger-ink); }
footer button { flex: none; }
@media (max-width: 780px) {
  .summary { grid-template-columns: max-content minmax(0, 1fr); }
}
@media (max-width: 600px) {
  .comparison { grid-template-columns: minmax(0, 1fr); grid-template-rows: 42% minmax(0, 1fr); }
  .files { border-right: 0; }
  footer { flex-wrap: wrap; }
}
</style>
