<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { ArrowRight, FastForward, GitCompare, RefreshCw, Upload, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { useGitAdvance } from '@/composables/useGitAdvance'
import type { HistoryFile } from '@/lib/gitHistory'
import GitDiffPreview from './GitDiffPreview.vue'

/** 控制器与工作台标签同寿命。父级正在读回时，即使预览仍可见也不能启动写入。 */
const props = defineProps<{ state: ReturnType<typeof useGitAdvance>; busy: boolean }>()
/** 弹窗由临时浮层打开，完成退出动画后交给父级恢复到长期存在的顶栏按钮。 */
const emit = defineEmits<{ restoreFocus: [] }>()
const {
  opened, checking, confirming, applying, preview, outgoing, publishing, action, pushPreview, pushSummary, total, problem, commits, hasMore, paging, pageError,
  net, files, listing, listError, commit, canConfirm, inspect, more, listFiles, showFile, review, back, confirm, close,
  pushBlock, cancelling, cancelProblem, cancelPush,
} = props.state
const { selected, parent, detail, detailLoading, detailError, file, diff, diffLoading, diffError,
  clearCommit, clearFile, selectCommit } = commit

/** 三种预览沿用同一比较视图。标题和读屏提示精确说明正在查看哪一侧的历史。 */
const title = computed(() => outgoing.value ? action.value + '预览' : '上游预览')
/** 二次确认直接命名即将执行的操作，便于键盘和读屏用户辨认。 */
const confirmTitle = computed(() => '确认' + action.value)
/** 预览和确认都明确说明联网后的限制，不能依据本地记录断言远端不存在该分支。 */
const publishPolicy = '只新建同名分支，远端若已存在将拒绝，成功后设置上游。'
/** 本地领先与上游领先使用不同的列表标签，实际比较范围始终取原生端的 base 与 target。 */
const side = computed(() => outgoing.value ? '本地' : '上游')
/** 推送时准备交付的本地 HEAD 是比较终点，不能显示成本机记录的上游提交。 */
const localOid = computed(() => outgoing.value ? preview.value?.comparison.target : preview.value?.comparison.head)
/** 预览只反映最近一次获取后的本机记录，不向用户暗示已联网核对。 */
const upstreamOid = computed(() => publishing.value ? undefined : outgoing.value ? preview.value?.comparison.head : preview.value?.comparison.target)

/** 仅将第一批文件放进文档，后续由用户展开；切换提交和父提交时回到第一批。 */
const batch = 80
const limit = ref(batch)
/** 整体比较和单次提交各自有独立错误及读取状态。 */
const fileProblem = computed(() => selected.value ? detailError.value : listError.value)
const readingFiles = computed(() => selected.value ? detailLoading.value : listing.value)
/** 首次发布以空树比较最终文件，单次提交继续显示实际所选父提交。 */
const base = computed(() => selected.value ? parent.value : publishing.value ? null : preview.value?.comparison.base)
const target = computed(() => selected.value?.oid ?? preview.value?.comparison.target)
/** 默认展示全量比较。无法唯一确定共同祖先时只能按提交阅读。 */
const unavailable = computed(() => !selected.value && !preview.value?.comparison.base)
/** 预览先聚焦关闭按钮，避免打开面板时连续回车触发操作。 */
const dismiss = ref<HTMLButtonElement>()
/** 进入确认时先聚焦安全的返回操作。 */
const cancelReview = ref<HTMLButtonElement>()
/** 撤销确认回到原预览入口，继续阅读相同的文件与提交。 */
const enterReview = ref<HTMLButtonElement>()
/** 写入时将焦点移至状态文本，避免重复按回车意外发起取消。 */
const progress = ref<HTMLElement>()
/** 取消请求无法证明远端未写入，原任务返回前始终保留风险提示。 */
const applyingText = computed(() => {
  if (!outgoing.value) return '正在复核并快进…'
  if (cancelProblem.value) return cancelProblem.value + '远端可能已更新。'
  return cancelling.value ? '已申请取消，远端可能已更新。正在等待' + action.value + '结束…'
    : '正在' + action.value + '。取消仅发送请求，远端可能已更新。'
})
/** 单字符状态使用工作台语义。目录与重命名两端都以纯文本显示。 */
const names: Record<string, string> = { A: '新增', M: '修改', D: '删除', R: '重命名', C: '复制', T: '类型变更' }

/** 重命名原路径和目标路径一起展示，长名称可悬停查看。 */
function pathLabel(change: HistoryFile) {
  return change.originalPath ? change.originalPath + ' → ' + change.path : change.path
}

/** 按原比较方式重试清单，不改动实际分支，也不自动进入确认。 */
function retryFiles() {
  if (selected.value) void selectCommit(selected.value, parent.value)
  else void listFiles()
}

/** 二次确认的 Esc 返回预览，其余情况关闭；已开始的 Git 写入不能通过关闭对话框中断。 */
function escape(event: KeyboardEvent) {
  if (event.isComposing || applying.value || confirming.value) event.preventDefault()
  if (!event.isComposing && confirming.value) back()
}

/** 确认、过期、失败和返回会替换弹窗内容，渲染后只在当前仍打开的面板内移动焦点。 */
async function focusPanel() {
  await nextTick()
  if (!opened.value) return
  /** 失效或拒绝时，确认入口已移除，回到可用的关闭按钮。 */
  const control = applying.value ? progress.value : confirming.value ? cancelReview.value : enterReview.value ?? dismiss.value
  control?.focus({ preventScroll: true })
}

watch(files, () => { limit.value = batch })
watch([confirming, applying, cancelling, problem], focusPanel)
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && close()">
    <DialogContent class="advance-dialog" :class="{ compact: confirming || !total, 'push-dialog': outgoing, 'publish-dialog': publishing }"
      :show-close-button="false" @escape-key-down="escape"
      @open-auto-focus.prevent="applying ? focusPanel() : nextTick(() => dismiss?.focus())"
      @close-auto-focus.prevent="emit('restoreFocus')"
      @interact-outside="(applying || confirming) && $event.preventDefault()">
      <header class="advance-header">
        <Upload v-if="outgoing" class="ic" />
        <GitCompare v-else class="ic" />
        <DialogTitle class="title">{{ confirming ? confirmTitle : title }}</DialogTitle>
        <span class="tag outline">本地记录</span>
        <button v-if="!confirming" type="button" class="btn ghost xs refresh" :disabled="checking || busy" @click="inspect(true)">
          <RefreshCw class="ic ic-xs" :class="{ 'animate-spin': checking }" />重新预览
        </button>
        <button ref="dismiss" class="btn ghost xs icon" type="button" :aria-label="'关闭' + title" :disabled="applying" @click="close">
          <X class="ic ic-sm" />
        </button>
      </header>
      <DialogDescription class="sr-only">
        {{ publishing ? '核对本分支的可达历史和最终文件。确认发布后才会连接远端。'
          : outgoing ? '核对本地独有的提交和文件变化。确认推送后才会连接远端。' : '查看本地已有的上游提交和文件变化。只有再次确认才会更新分支和工作树。' }}
      </DialogDescription>

      <p v-if="problem" class="notice error" role="alert">{{ problem }}</p>
      <p v-else-if="!preview" class="notice" role="status">{{ outgoing ? '正在核对' + action + '目标和本地提交…' : '正在核对上游和工作区…' }}</p>
      <template v-else-if="confirming">
        <section v-if="pushPreview" class="confirm-scope">
          <p v-if="publishing">拟发布到 <bdi class="mono">{{ pushPreview.upstream }}</bdi>。
            本分支可达 <strong>{{ total }}</strong> 个提交，最终包含 <strong>{{ net?.length }}</strong> 个文件。</p>
          <p v-else>将本地分支 <bdi class="mono">{{ pushPreview.branch }}</bdi> 的 <strong>{{ total }}</strong> 个提交
            推送到 <bdi class="mono">{{ pushPreview.upstream }}</bdi>，净变化涉及 <strong>{{ net?.length }}</strong> 个文件。</p>
          <dl>
            <dt>工作树</dt><dd class="mono" dir="ltr">{{ pushPreview.root }}</dd>
            <dt>本地分支</dt><dd class="mono"><bdi>{{ pushPreview.branch }}</bdi></dd>
            <dt>远端</dt><dd class="mono"><bdi>{{ pushPreview.remote }}</bdi></dd>
            <dt>主机或仓库</dt><dd><bdi>{{ pushPreview.endpoint }}</bdi></dd>
            <dt>目标引用</dt><dd class="mono"><bdi>{{ pushPreview.destination }}</bdi></dd>
            <template v-if="!publishing"><dt>上游提交</dt><dd class="mono">{{ pushPreview.comparison.head }}</dd></template>
            <dt>本地 HEAD</dt><dd class="mono">{{ pushPreview.comparison.target }}</dd>
          </dl>
          <p v-if="publishing" class="muted">{{ publishPolicy }}{{ pushSummary }}</p>
          <p v-else class="muted">仅推送上游提交之后、截至本地 HEAD 的提交历史，不包含暂存区和工作区中未提交的内容。
            上游提交取自本机记录，远端可能已有更新。本次不会强制推送。</p>
        </section>
        <section v-else class="confirm-scope">
          <p>将 <bdi class="mono">{{ preview.branch }}</bdi> 快进到 <bdi class="mono">{{ preview.upstream }}</bdi>
            已获取的提交。共引入 <strong>{{ preview.behind }}</strong> 个提交，更新 <strong>{{ net?.length }}</strong> 个文件。</p>
          <dl>
            <dt>工作树</dt><dd class="mono" dir="ltr">{{ preview.root }}</dd>
            <dt>当前提交</dt><dd class="mono">{{ preview.comparison.head }}</dd>
            <dt>目标提交</dt><dd class="mono">{{ preview.comparison.target }}</dd>
          </dl>
          <p class="muted">仅更新这个工作树、索引和当前分支。不会再次获取、创建合并提交或自动搁置改动。Git 会运行已配置的本地钩子。</p>
        </section>
        <footer :class="{ 'push-actions': outgoing }">
          <span v-if="applying" ref="progress" tabindex="-1" :role="cancelProblem ? 'alert' : 'status'"
            :class="{ warning: outgoing }">{{ applyingText }}</span>
          <button v-if="outgoing && applying" type="button" class="btn" :disabled="cancelling" @click="cancelPush">取消{{ action }}</button>
          <button v-else ref="cancelReview" type="button" class="btn" :disabled="applying" @click="back">返回预览</button>
          <button type="button" class="btn primary" :disabled="!canConfirm" @click="confirm">
            <Upload v-if="outgoing" class="ic ic-sm" />
            <FastForward v-else class="ic ic-sm" />{{ applying ? action + '中…' : confirmTitle }}
          </button>
        </footer>
      </template>
      <template v-else>
        <div class="ends">
          <span>当前</span>
          <bdi class="mono" :title="preview.branch">{{ preview.branch }}</bdi>
          <code v-if="!publishing" :title="localOid">{{ localOid?.slice(0, 8) }}</code>
          <ArrowRight class="ic ic-xs" />
          <span>{{ publishing ? '拟设上游' : '上游' }}</span>
          <bdi class="mono" :title="preview.upstream">{{ preview.upstream }}</bdi>
          <code v-if="!publishing" :title="upstreamOid">{{ upstreamOid?.slice(0, 8) }}</code>
          <span v-if="publishing" class="counts tab-num">可达 {{ total }} 个提交</span>
          <span v-else class="counts tab-num">领先 {{ preview.ahead }} · 落后 {{ preview.behind }}</span>
        </div>
        <section v-if="pushPreview" class="push-target" :aria-label="action + '目标'">
          <p>{{ action }}至 <bdi class="mono">{{ pushPreview.remote }}</bdi> · <bdi>{{ pushPreview.endpoint }}</bdi> ·
            <bdi class="mono">{{ pushPreview.destination }}</bdi></p>
          <p v-if="publishing" class="local-target">
            <span>工作树 <bdi class="mono" dir="ltr">{{ pushPreview.root }}</bdi></span>
            <span>本地 HEAD <code>{{ localOid }}</code></span>
          </p>
          <p v-if="publishing">{{ publishPolicy }}</p>
          <p role="status">{{ pushSummary }}</p>
        </section>
        <div v-if="total" class="comparison">
          <section class="commits" :aria-label="publishing ? '本地可达提交' : side + '独有提交'">
            <button class="summary" :aria-pressed="!selected" type="button" @click="clearCommit">
              <GitCompare class="ic ic-sm" />{{ publishing ? '最终文件' : '全部变化' }}
              <span v-if="net" class="tab-num">{{ net.length }} 个文件</span>
            </button>
            <h3>{{ publishing ? '可达' : side }}提交 <span class="tab-num">{{ total }}</span></h3>
            <div class="commit-list">
              <button v-for="item in commits" :key="item.oid" class="incoming" type="button" :aria-pressed="selected === item"
                :title="item.subject + '\n' + item.oid" @click="selectCommit(item)">
                <bdi>{{ item.subject || '（无标题）' }}</bdi>
                <small><code>{{ item.oid.slice(0, 8) }}</code><bdi>{{ item.author }}</bdi>
                  <time :datetime="item.date" :title="item.date">{{ item.date.slice(0, 10) }}</time>
                </small>
              </button>
              <p v-if="pageError" class="error" role="alert">{{ pageError }}</p>
              <button v-if="hasMore" class="btn ghost xs" type="button" :disabled="paging" @click="more">
                {{ paging ? '正在读取…' : pageError ? '重试当前页' : '加载更多提交' }}
              </button>
            </div>
          </section>
          <section class="changes" :aria-label="side + '文件变化'">
            <div class="range">
              <strong>{{ selected ? '本次提交' : publishing ? '最终文件' : preview.ahead && preview.behind ? '从共同祖先比较' : '全部文件变化' }}</strong>
              <code v-if="!unavailable" :title="(base || '空树') + ' → ' + target">
                {{ base?.slice(0, 8) || '空树' }} → {{ target?.slice(0, 8) }}
              </code>
              <select v-if="selected && selected.parents.length > 1" class="f-select" aria-label="比较父提交" :value="parent"
                @change="selectCommit(selected, ($event.target as HTMLSelectElement).value)">
                <option v-for="(oid, i) in selected.parents" :key="oid" :value="oid">父提交 {{ i + 1 }} · {{ oid.slice(0, 8) }}</option>
              </select>
            </div>
            <p v-if="detail" class="description">{{ detail.message }}</p>
            <p v-if="unavailable" class="notice" role="status">没有唯一的共同祖先。选择一条{{ side }}提交即可查看它的文件变化。</p>
            <p v-else-if="readingFiles" class="notice" role="status">正在读取文件清单…</p>
            <div v-else-if="fileProblem" class="notice error" role="alert">
              {{ fileProblem }} <button class="btn xs" type="button" @click="retryFiles">重新读取</button>
            </div>
            <p v-else-if="!files.length" class="notice" role="status">{{ publishing && !selected ? '本地 HEAD 的文件树为空。' : '两端文件内容一致。' }}</p>
            <template v-else>
              <div class="file-list" :class="{ reduced: !!file }" :key="(base ?? '') + target">
                <button v-for="change in files.slice(0, limit)" :key="change.path" type="button" class="g-file g-file-btn"
                  :aria-pressed="file === change" :title="pathLabel(change)" @click="showFile(change)">
                  <span :class="['st-chip', change.status]" :aria-label="names[change.status] || change.status">{{ change.status }}</span>
                  <bdi class="g-file-name">{{ pathLabel(change) }}</bdi>
                  <span class="kind">{{ names[change.status] || change.status }}</span>
                </button>
                <button v-if="files.length > limit" type="button" class="btn xs ghost" @click="limit += batch">
                  再显示 {{ Math.min(batch, files.length - limit) }} 个文件
                </button>
              </div>
              <section v-if="file" class="patch" :aria-label="side + '文件差异'">
                <header class="diff-hd">
                  <bdi class="mono" :title="pathLabel(file)">{{ pathLabel(file) }}</bdi>
                  <button type="button" class="btn ghost xs icon" aria-label="收起文件差异" @click="clearFile"><X class="ic ic-xs" /></button>
                </header>
                <p v-if="diffLoading" class="notice" role="status">正在读取文件差异…</p>
                <div v-else-if="diffError" class="notice error" role="alert">
                  {{ diffError }} <button type="button" class="btn xs" @click="showFile(file)">重新读取</button>
                </div>
                <GitDiffPreview v-else-if="diff" :diff="diff" />
              </section>
              <p v-else class="hint">选择文件查看差异。</p>
            </template>
          </section>
        </div>
        <footer>
          <span v-if="preview.blockedReason || pushBlock" :class="{ warning: total }" role="status">{{ preview.blockedReason || pushBlock }}</span>
          <span v-else-if="listError || pageError || (outgoing && (detailError || diffError))" class="warning">请先重新读取完整的{{ title }}。</span>
          <span v-else-if="publishing">仅查看本机记录，确认发布后才会连接远端。</span>
          <span v-else-if="outgoing">仅比较本机记录，远端可能已有新提交。</span>
          <span v-else>仅比较本机记录。确认后将快进整个分支。</span>
          <button class="btn" type="button" @click="close">关闭</button>
          <button v-if="outgoing || preview.token" ref="enterReview" type="button" class="btn primary" :disabled="!canConfirm" @click="review">
            <Upload v-if="outgoing" class="ic ic-sm" />
            <FastForward v-else class="ic ic-sm" />{{ action }}当前分支…
          </button>
        </footer>
      </template>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* Reka 通过 Portal 创建容器，外壳不带父组件的作用域属性。只为这一个弹窗覆盖通用表单尺寸。 */
:global(.advance-dialog[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 0; padding: 0; overflow: hidden; color: var(--ink);
  width: min(914px, calc(100vw - 36px)); max-width: none; height: min(628px, calc(100vh - 48px));
  max-height: calc(100vh - 32px); font-size: 12px; line-height: 1.55;
}
:global(.advance-dialog.compact[data-slot="dialog-content"]) { width: min(548px, calc(100vw - 32px)); height: auto; overflow: auto; }
.advance-header, .ends, .range, footer, .summary, .incoming small {
  display: flex; align-items: center; gap: 8px; min-width: 0; flex: none;
}
.advance-header { padding: 9px 14px; border-bottom: 1px solid var(--line); }
.title { font-size: 14px; font-weight: 600; }
.advance-header .tag, footer span { margin-right: auto; }
.ends { flex-wrap: wrap; gap: 4px 8px; padding: 9px 15px; color: var(--ink-2); user-select: text; }
.ends bdi { color: var(--ink); font-weight: 600; max-width: 26%; }
.ends code, .range code { font-size: 11.6px; color: var(--ink-2); }
.counts { margin-left: auto; white-space: nowrap; }
.push-target { flex: none; max-height: 6lh; overflow: auto; padding: 0 15px 9px; user-select: text; overflow-wrap: anywhere; }
.push-target p { margin: 0; }
.push-target p + p { color: var(--ink-2); margin-top: 2px; }
.local-target { display: flex; flex-wrap: wrap; column-gap: 18px; }
.local-target span { min-width: 0; }
.local-target code { font-size: 11.6px; }
.comparison { display: grid; grid-template-columns: min(34%, 310px) minmax(0, 1fr); min-height: 0; flex: 1; border-top: 1px solid var(--line); }
.commits, .changes, .patch { display: flex; flex-direction: column; min-width: 0; min-height: 0; }
.commits { border-right: 1px solid var(--line); padding: 6px; }
.summary, .incoming { width: 100%; text-align: left; border-radius: var(--r-ctl); padding: 7px 9px; }
.summary { font-weight: 550; }
.summary span, .kind { margin-left: auto; flex: none; font-weight: 400; font-size: 11px; color: var(--ink-2); }
.commits h3 { margin: 8px 8px 2px; font-size: 11px; font-weight: 550; color: var(--ink-2); }
.commits h3 span { margin-left: 5px; }
.commit-list, .file-list { overflow: auto; overscroll-behavior: contain; min-height: 0; }
.commit-list { flex: 1; }
.commit-list p { padding: 6px 9px; overflow-wrap: anywhere; }
.incoming { display: block; }
.incoming small { margin-top: 3px; font-size: 11px; color: var(--ink-2); }
.incoming time { white-space: nowrap; margin-left: auto; overflow: hidden; text-overflow: ellipsis; }
.incoming bdi, .ends bdi, .diff-hd bdi { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.summary:hover, .incoming:hover { background: var(--hover); }
.comparison button[aria-pressed="true"] { background: var(--sel-bg); }
.comparison button:focus-visible { outline-offset: -2px; }
.range, .diff-hd { background: var(--island-alt); border-bottom: 1px solid var(--line); padding: 7px 12px; }
.range { flex-wrap: wrap; gap: 5px 12px; }
.range code { user-select: text; }
.range select { margin-left: auto; font-size: 11.5px; max-width: 100%; }
.description { white-space: pre-wrap; overflow-wrap: anywhere; max-height: 20%; overflow: auto; padding: 7px 12px; border-bottom: 1px solid var(--line); user-select: text; }
.file-list { padding: 4px 6px; }
.file-list.reduced { max-height: 34%; min-height: min(20%, 62px); }
.file-list button.g-file { width: 100%; gap: 7px; padding: 0 8px; }
.st-chip { font-family: Consolas, monospace; background: var(--soft); }
.st-chip.R { background: var(--st-m-bg); color: var(--st-m-ink); }
.patch { flex: 1; border-top: 1px solid var(--line); }
.diff-hd { padding-block: 3px; }
.diff-hd bdi { user-select: text; }
.hint { padding: 4px 14px; color: var(--ink-2); font-size: 11.5px; }
.notice, .confirm-scope { margin: 0; padding: 18px; overflow-wrap: anywhere; user-select: text; overflow: auto; }
.confirm-scope { display: grid; gap: 14px; min-height: 0; font-size: 13px; }
.confirm-scope dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 7px 14px; background: var(--island-alt); padding: 12px; font-size: 12px; }
.confirm-scope dd { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; }
.confirm-scope dt, footer span { color: var(--ink-2); }
footer { padding: 9px 14px; justify-content: end; background: var(--island-alt); border-top: 1px solid var(--line); }
footer span { user-select: text; overflow: auto; overflow-wrap: anywhere; max-height: 5lh; }
footer .warning { color: var(--warn-ink); }
footer button { flex: none; }
.push-actions .primary { min-width: 90px; }
@media (max-height: 570px), (max-width: 640px) {
  /* 小屏预览整体滚动，确认页单独滚动目标详情，始终露出操作按钮与取消状态。 */
  :global(.advance-dialog:not(.compact)[data-slot="dialog-content"]) { overflow-y: auto; }
  .comparison { min-height: 270px; }
}
@media (max-width: 640px) {
  .comparison { grid-template-columns: minmax(0, 1fr); grid-template-rows: 36% minmax(0, 1fr); min-height: 400px; }
  .commits { border: 0; border-bottom: 1px solid var(--line); }
  .commits h3 { margin-top: 4px; }
  .counts { margin-left: 0; }
  footer { flex-wrap: wrap; }
  footer span { width: 100%; }
}
@media (max-width: 420px) {
  .advance-header .tag, .kind { display: none; }
  .advance-header .title { margin-right: auto; }
  .confirm-scope { padding: 12px; gap: 10px; }
  .confirm-scope dl { grid-template-columns: minmax(0, 1fr); gap: 2px; }
  .confirm-scope dt:not(:first-child) { margin-top: 5px; }
}
@media (min-width: 641px) and (max-width: 748px) {
  .incoming time { display: none; }
}
</style>
