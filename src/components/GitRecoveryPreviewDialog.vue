<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { Files, FolderOpen, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { useGitRecoveryPreview } from '@/composables/useGitRecoveryPreview'
import { previewGit } from '@/lib/git'
import { recoveryDesktop } from '@/lib/gitRecoveryPreview'

/** 按工作台隔离控制器，关闭时由当前标签决定是否还可以恢复焦点。 */
const props = defineProps<{ state: ReturnType<typeof useGitRecoveryPreview> }>()
const emit = defineEmits<{ restoreFocus: [] }>()
const {
  opened, report, problem, task, parent, destination, totals, canRebuild, inspect, chooseParent, back, confirm, close,
} = props.state
/** 默认聚焦安全操作，重建进行中只允许读屏定位进度。 */
const dismiss = ref<HTMLButtonElement>()
const sourceButton = ref<HTMLButtonElement>()
const parentButton = ref<HTMLButtonElement>()
const backButton = ref<HTMLButtonElement>()
const progress = ref<HTMLElement>()

/** 精确展示字节数，零字节和缺失必须可区分。 */
function bytes(size: number) {
  return size.toLocaleString('zh-CN') + ' B'
}

/** 原生选择器返回后焦点放回对应入口，确认页始终先聚焦返回按钮。 */
async function focusPanel(returnToParent = false) {
  await nextTick()
  if (!opened.value) return
  const control = task.value === 'writing' ? progress.value : parent.value ? backButton.value
    : task.value || destination.value || !recoveryDesktop() ? dismiss.value
    : returnToParent && canRebuild.value ? parentButton.value : sourceButton.value
  control?.focus({ preventScroll: true })
}
watch([task, parent, problem, report], (_, [previousTask, previousParent]) => {
  void focusPanel(previousTask === 'parent' || !!previousParent)
})

/** Esc 只退出一层，输入法确认、长按和正在写入时不关闭。 */
function escape(event: KeyboardEvent) {
  if (event.isComposing || event.repeat || task.value === 'writing' || parent.value) event.preventDefault()
  if (!event.isComposing && !event.repeat && parent.value) back()
}
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && close()">
    <DialogContent class="rebuild-dialog" :class="{ expanded: report && !parent }" :show-close-button="false"
      @open-auto-focus.prevent="focusPanel()" @close-auto-focus.prevent="!opened && emit('restoreFocus')"
      @escape-key-down="escape" @interact-outside="parent && $event.preventDefault()"
      @keydown.enter.capture="($event.repeat || $event.isComposing) && $event.preventDefault()">
      <header>
        <Files class="ic" />
        <DialogTitle class="title">{{ destination ? '文件已重建' : parent ? '确认重建文件' : '恢复预览' }}</DialogTitle>
        <span v-if="previewGit" class="tag warn">只读演示</span>
        <span v-if="report" class="tag" :class="report.version === 1 ? 'warn' : 'outline'">
          {{ report.version === 1 ? 'v1 · 仅核对结构' : 'v2 · 摘要核对通过' }}
        </span>
        <button ref="dismiss" type="button" class="btn ghost xs icon" aria-label="关闭恢复预览" :disabled="task === 'writing'" @click="close">
          <X class="ic ic-sm" />
        </button>
      </header>
      <DialogDescription class="description">
        {{ destination ? '请妥善保管新目录中的明文文件。' : '只使用可信副本。摘要核对不能证明备份来源。' }}
      </DialogDescription>
      <section v-if="destination" class="panel" tabindex="0" role="status">
        <strong>已保存到新目录</strong>
        <bdi class="path mono">{{ destination }}</bdi>
        <p>原文件位于 files/，清单位于同级 manifest.json。源副本和工作树保持原样。</p>
      </section>
      <section v-else-if="parent && report" class="panel" tabindex="0">
        <strong>导出副本</strong><bdi class="path mono">{{ report.source }}</bdi>
        <strong>在此父目录下新建目录</strong><bdi class="path mono">{{ parent }}</bdi>
        <p>将按原路径重建 {{ totals.count }} 个文件（{{ bytes(totals.bytes) }}），跳过 {{ totals.skipped }} 个缺失项。</p>
        <p class="attention">只在全新目录中写入 files/ 下的明文原件和同级 manifest.json。请确认父目录可信且位于仓库外。</p>
        <p>不写入索引（index），不修改工作树，不移除源副本。</p>
      </section>
      <template v-else-if="report">
        <dl class="summary" tabindex="0">
          <dt>导出目录</dt><dd class="mono"><bdi>{{ report.source }}</bdi></dd>
          <dt>第一父提交 · 本地</dt><dd class="mono">{{ report.head }}</dd>
          <dt>第二父提交 · 合入端</dt><dd class="mono">{{ report.target }}</dd>
          <dt>拟写入提交</dt><dd class="mono">{{ report.commit }}</dd>
          <dt>原索引</dt><dd>{{ bytes(report.indexSize) }} · 不写入</dd>
        </dl>
        <h3>原文件路径 <span class="tab-num">合计 {{ totals.count }} 个 · {{ bytes(totals.bytes) }}　跳过 {{ totals.skipped }} 个</span></h3>
        <ul class="files" aria-label="按原路径重建的文件及缺失项" tabindex="0">
          <li v-for="file in report.files" :key="file.path">
            <bdi class="mono">{{ file.path }}</bdi>
            <span v-if="file.size === null" class="attention">缺失 · 跳过</span>
            <span v-else class="tab-num">{{ bytes(file.size) }}</span>
          </li>
          <li v-if="!report.files.length">清单中没有文件记录。</li>
        </ul>
      </template>
      <div v-else class="panel">
        <p v-if="problem" role="alert">{{ problem }}</p>
        <p v-else-if="task" role="status">{{ task === 'source' ? '请选择已有的导出目录…' : '正在核对导出副本…' }}</p>
        <p v-else-if="!recoveryDesktop()">请在桌面应用中预览导出目录。</p>
        <template v-else>
          <strong>选择 CodeNest 已导出的合并备份目录</strong>
          <p>无需打开原仓库。先核对清单，再决定是否在仓库外按原路径重建文件。旧版 v1 仅支持预览。</p>
        </template>
      </div>
      <footer v-if="parent">
        <span v-if="task === 'writing'" ref="progress" role="status" tabindex="-1">正在复核并重建文件…</span>
        <button ref="backButton" type="button" class="btn" :disabled="!!task" @click="back">返回预览</button>
        <button type="button" class="btn primary" :disabled="!canRebuild" @click="$event.detail < 2 && confirm()">确认重建</button>
      </footer>
      <footer v-else-if="destination || !recoveryDesktop()">
        <span v-if="previewGit">浏览器演示不读取本机目录，不支持重建。</span>
        <button type="button" class="btn" @click="close">{{ destination ? '完成' : '关闭' }}</button>
      </footer>
      <footer v-else>
        <span v-if="task === 'parent'" role="status">请选择仓库外可信的父目录…</span>
        <span v-else-if="report?.version === 1" class="attention">旧版没有内容摘要，仅可预览。</span>
        <span v-else-if="report && !totals.count" class="attention">没有可重建的原件。</span>
        <span v-else-if="report">在仓库外新建目录，不修改工作树。</span>
        <button ref="sourceButton" type="button" class="btn" :class="{ primary: !report }" :disabled="!!task" @click="inspect()">
          <FolderOpen class="ic ic-sm" />{{ report ? '重选副本…' : '选择导出目录…' }}
        </button>
        <button v-if="report" ref="parentButton" type="button" class="btn primary" :disabled="!canRebuild" @click="chooseParent">
          选择重建父目录…
        </button>
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 复用工作台暖纸色板。只在清单页展开，确认和回执保留完整可复制的路径。 */
:global(.rebuild-dialog[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 0; padding: 0; overflow: hidden; color: var(--ink);
  width: min(506px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 32px);
  font-size: 12px; line-height: 1.5;
}
:global(.rebuild-dialog.expanded[data-slot="dialog-content"]) {
  width: min(660px, calc(100vw - 32px)); height: min(498px, calc(100vh - 32px));
}
header, footer, h3, li { display: flex; align-items: center; gap: 8px; padding: 9px 14px; flex: none; }
.title { font-size: 14px; font-weight: 600; }
header button, h3 span, li span { margin-left: auto; flex: none; }
.description, dt, h3 span, footer span { color: var(--ink-2); font-size: 12px; font-weight: 400; }
.description { margin: 0; padding: 0 14px 9px; }
.panel, .summary, .files { overflow: auto; overflow-wrap: anywhere; user-select: text; border-top: 1px solid var(--line); }
.panel, .summary { display: grid; gap: 6px; padding: 12px 14px; }
.path { padding: 6px 8px; background: var(--island-alt); }
.mono, [role="alert"] { white-space: pre-wrap; font-size: 11.5px; }
.summary { grid-template-columns: max-content minmax(0, 1fr); gap: 4px 12px; max-height: 45%; }
.files { flex: 1; }
li { padding-block: 6px; border-bottom: 1px solid var(--line); }
li:hover { background: var(--hover); }
h3, footer { background: var(--island-alt); border-top: 1px solid var(--line); flex-wrap: wrap; }
h3 { padding-block: 5px; font-weight: 550; }
footer { justify-content: flex-end; }
footer span { margin-right: auto; }
.attention { color: var(--warn-ink); }
[role="alert"] { color: var(--danger-ink); }
.files:focus-visible, .summary:focus-visible, .panel:focus-visible { outline-offset: -2px; }
</style>
