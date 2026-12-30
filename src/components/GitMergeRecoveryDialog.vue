<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { Files, FolderOpen, RefreshCw, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { useGitMergeRecovery } from '@/composables/useGitMergeRecovery'
import type { RecoveryFile, MergeRecovery } from '@/lib/gitMergeRecovery'
import { previewGit } from '@/lib/git'
import GitDiffPreview from './GitDiffPreview.vue'

/** 每个工作台独享的控制器，弹窗不缓存文件内容或核对令牌。 */
const props = defineProps<{ state: ReturnType<typeof useGitMergeRecovery> }>()
/** 由工作台确认触发按钮仍在可见标签中，再恢复焦点。 */
const emit = defineEmits<{ restoreFocus: []; preview: [source: string] }>()
const {
  opened, report, selected, diff, ready, reading, comparing, problem, inspect, select, close,
  choosing, parent, exporting, destination, canExport, chooseParent, back, confirm,
} = props.state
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
/** 确认页默认聚焦返回按钮，防止选择目录时的回车继续触发写入。 */
const backButton = ref<HTMLButtonElement>()
const exportButton = ref<HTMLButtonElement>()
/** 导出中没有可用的按钮，进度文本供键盘与读屏定位。 */
const progress = ref<HTMLElement>()

/** 区分空文件与缺失，显示精确字节数，避免舍入掩盖细微差异。 */
function bytes(size: number | null) {
  return size === null ? '缺失' : size.toLocaleString('zh-CN') + ' B'
}

/** 等待面板更新，避免已关闭的弹窗重新获取焦点。 */
async function focusPanel(returnToExport = false) {
  await nextTick()
  if (!opened.value) return
  const control = exporting.value ? progress.value : parent.value ? backButton.value
    : returnToExport && canExport.value ? exportButton.value : dismiss.value
  control?.focus({ preventScroll: true })
}
watch([parent, choosing, reading, problem, exporting], (_, [previousParent, wasChoosing]) => {
  void focusPanel(!!previousParent || wasChoosing)
})

/** Esc 先退出确认，再关闭弹窗。原生写入已发出时不可假装取消。 */
function escape(event: KeyboardEvent) {
  if (event.isComposing || event.repeat || exporting.value || parent.value) event.preventDefault()
  if (!event.isComposing && !event.repeat && parent.value) back()
}
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && !exporting && close()">
    <DialogContent class="recovery-dialog" :class="{ compact: parent || destination }" :show-close-button="false"
      @open-auto-focus.prevent="focusPanel()" @close-auto-focus.prevent="!opened && emit('restoreFocus')"
      @escape-key-down="escape" @interact-outside="(parent || exporting) && $event.preventDefault()"
      @keydown.enter.capture="$event.repeat && $event.preventDefault()">
      <header>
        <Files class="ic" />
        <DialogTitle class="title">{{ parent ? '确认导出备份' : destination ? '备份已导出' : '核对合并备份' }}</DialogTitle>
        <span class="tag outline">{{ previewGit ? '只读演示' : parent || destination ? '明文副本' : '只读核对' }}</span>
        <button ref="dismiss" type="button" class="btn ghost xs icon" aria-label="关闭备份核对" :disabled="exporting" @click="close">
          <X class="ic ic-sm" />
        </button>
      </header>
      <DialogDescription class="description">
        <template v-if="report">{{ report.version === 1 ? '旧版 v1 仅核对清单结构' : 'v2 清单与内容摘要核对通过' }}，不能证明备份来源。</template>
        请仅使用可信副本，先另行保全当前编辑和未跟踪文件。
      </DialogDescription>
      <p v-if="reading" role="status" class="message">正在核对备份与当前工作树…</p>
      <p v-else-if="problem" role="alert" class="message">{{ problem }}</p>
      <div v-else-if="destination" class="receipt" role="status" tabindex="0">
        <strong>已保存到新目录</strong>
        <bdi class="mono">{{ destination }}</bdi>
        <p>请妥善保管明文副本，当前编辑未导出。</p>
      </div>
      <div v-else-if="parent && report" class="receipt" tabindex="0">
        <strong>来源工作树</strong><bdi class="mono">{{ report.root }}</bdi>
        <strong>在以下父目录中新建目录</strong><bdi class="mono">{{ parent }}</bdi>
        <p class="attention">将以明文导出备份清单、原索引和文件的编号副本，可能含敏感信息。请选择可信目录。</p>
        <p>不包含当前编辑，不恢复文件，不修改源备份或工作树。</p>
      </div>
      <template v-else-if="report">
        <dl class="summary" tabindex="0">
          <dt>工作树</dt><dd class="mono root">{{ report.root }}</dd>
          <dt>原本地提交</dt><dd class="mono">{{ report.head }}</dd>
          <dt>合入端提交</dt><dd class="mono">{{ report.target }}</dd>
          <dt>拟写入提交</dt><dd class="mono">{{ report.commit }}</dd>
          <dt>实际 HEAD</dt><dd class="mono">{{ report.currentHead ?? '缺失（无法确定当前提交）' }}</dd>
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
            <h3>文件差异<bdi v-if="selected" class="mono" tabindex="0">{{ selected.path }}</bdi></h3>
            <p v-if="comparing" role="status" class="message">正在读取差异…</p>
            <GitDiffPreview v-else-if="diff" :key="selected?.path" :diff="diff" />
            <p v-else class="message">选择清单中的文件，查看备份到当前的差异。</p>
          </section>
        </div>
        <p v-else class="message">清单中没有文件记录。</p>
      </template>
      <footer v-if="parent">
        <span v-if="exporting" ref="progress" tabindex="-1" role="status">正在复核并导出备份…</span>
        <button ref="backButton" type="button" class="btn" :disabled="exporting" @click="back">返回核对</button>
        <button type="button" class="btn primary" :disabled="!canExport" @click="$event.detail < 2 && confirm()">确认导出</button>
      </footer>
      <footer v-else>
        <span v-if="choosing" role="status">请选择新目录的父目录…</span>
        <span v-else>{{ previewGit ? '浏览器演示不支持导出。' : '不会恢复文件或修改源备份。' }}</span>
        <button type="button" class="btn" :disabled="!ready" @click="inspect"><RefreshCw class="ic ic-sm" />重新核对</button>
        <template v-if="destination">
          <button type="button" class="btn" aria-haspopup="dialog" @click="emit('preview', destination)">恢复预览</button>
          <button type="button" class="btn primary" @click="close">完成</button>
        </template>
        <button v-else-if="report" ref="exportButton" type="button" class="btn primary" :disabled="!canExport" @click="chooseParent">
          <FolderOpen class="ic ic-sm" />导出备份…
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
:global(.recovery-dialog.compact[data-slot="dialog-content"]) { width: min(550px, calc(100vw - 32px)); height: auto; }
header, footer, h3 { display: flex; align-items: center; gap: 8px; flex: none; padding: 9px 14px; }
.receipt { display: grid; gap: 6px; padding: 12px 14px; border-top: 1px solid var(--line); overflow: auto; user-select: text; overflow-wrap: anywhere; }
.receipt bdi { padding: 6px 8px; background: var(--island-alt); }
.receipt p { margin-top: 4px; }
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
.mono, small { font-size: 11.5px; }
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
footer { justify-content: flex-end; }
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
