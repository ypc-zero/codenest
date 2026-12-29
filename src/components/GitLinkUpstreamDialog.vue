<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { ArrowDown, ArrowUp, GitBranch, Link2, RefreshCw, Search, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { useGitLinkUpstream } from '@/composables/useGitLinkUpstream'
import { previewLink } from '@/lib/gitLinkUpstream'

/** 每个工作台标签只注入自己的控制器，弹窗不持有全局选择或独立的写入入口。 */
const props = defineProps<{
  /** 当前标签独占的选择、只读预览和最终确认状态。 */ state: ReturnType<typeof useGitLinkUpstream>
}>()
/** 保留控制器的响应式引用，使预览、确认和写入进度使用同一份数据。 */
const {
  opened, close, restoreFocus, source, remote, choices, search, filtered, remoteBranch, loading, preview, confirming,
  applying, problem, canReload, canReview, canConfirm, chooseRemote, chooseBranch, reload, review, back, confirm,
} = props.state

/** 首屏只挂载一批单选项。搜索始终检查全量候选，可直接定位尚未展开的分支。 */
const batch = 60
/** 远端或搜索条件变化时回到首批，避免沿用此前的大量 DOM 节点。 */
const limit = ref(batch)
/** 开窗时优先定位到远端选择器，避免连续回车误触提交。 */
const remotePicker = ref<HTMLSelectElement>()
/** 错误或过期后回到始终可见的关闭按钮。 */
const dismiss = ref<HTMLButtonElement>()
/** 返回选择页时恢复到原来的核对入口。 */
const reviewButton = ref<HTMLButtonElement>()
/** 确认页首先聚焦无副作用的返回操作。 */
const backButton = ref<HTMLButtonElement>()
/** 配置写入时不提供取消动作，焦点移至可读的状态文本。 */
const progress = ref<HTMLElement>()

/** 在当前面板渲染后恢复键盘位置，关闭或切仓后不抢占其他标签的焦点。 */
async function focusPanel() {
  await nextTick()
  if (!opened.value) return
  /** 只有从确认返回时才有可用的核对按钮，初次选择前聚焦远端。 */
  const control = applying.value ? progress.value : confirming.value ? backButton.value
    : problem.value ? dismiss.value : canReview.value ? reviewButton.value : remotePicker.value
  control?.focus({ preventScroll: true })
}

/** 输入法组词或写入时拦截 Esc。确认页先返回预览，选择页交给对话框正常关闭。 */
function escape(event: KeyboardEvent) {
  if (event.isComposing || applying.value || confirming.value) event.preventDefault()
  if (!event.isComposing && confirming.value && !applying.value) back()
}

/** 预览切换到确认时按钮位置会变化，阻止双击的第二下误写配置。双击选取提交编号仍然可用。 */
function guardRepeatedButton(event: MouseEvent) {
  if (event.detail < 2 || !(event.target instanceof Element) || !event.target.closest('button')) return
  event.preventDefault()
  event.stopPropagation()
  void focusPanel()
}

watch([choices, search], () => { limit.value = batch })
watch([confirming, applying, problem], focusPanel)
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && close()">
    <DialogContent class="link-upstream-dialog" :class="{ compact: confirming || !!problem }" :show-close-button="false"
      @open-auto-focus.prevent="focusPanel" @close-auto-focus.prevent="restoreFocus" @escape-key-down="escape"
      @click.capture="guardRepeatedButton" @keydown.enter.capture="$event.repeat && $event.preventDefault()"
      @interact-outside="(confirming || applying) && $event.preventDefault()">
      <header class="link-header">
        <Link2 class="ic" />
        <DialogTitle class="title">{{ confirming ? '确认关联上游' : '关联已有上游' }}</DialogTitle>
        <span class="tag outline">{{ previewLink ? '只读演示' : '本机记录' }}</span>
        <button ref="dismiss" type="button" class="btn ghost xs icon" aria-label="关闭关联上游" :disabled="applying" @click="close">
          <X class="ic ic-sm" />
        </button>
      </header>
      <DialogDescription class="link-description">
        远端分支取自本机已有的跟踪记录，远端可能已有更新。这里不会获取或推送。
      </DialogDescription>

      <p v-if="problem" class="problem error" role="alert">{{ problem }}</p>
      <div v-else-if="source" class="link-body" :class="{ review: confirming }">
        <section v-if="!confirming" class="picker" aria-label="选择已有的远端分支">
          <label class="remote-field">
            远端
            <select ref="remotePicker" class="f-select mono" aria-label="选择关联远端" :value="remote" :title="remote"
              @change="chooseRemote(($event.target as HTMLSelectElement).value)">
              <option v-if="!remote" disabled value="">请选择远端</option>
              <option v-for="name in source.remotes" :key="name" :value="name">{{ name }}</option>
            </select>
          </label>
          <label class="branch-search">
            <Search class="ic ic-sm" />
            <input v-model="search" class="f-input" type="search" aria-label="搜索远端分支" autocomplete="off"
              spellcheck="false" placeholder="搜索远端分支" :disabled="!choices.length" />
          </label>
          <p v-if="!remote" class="hint">请选择远端，查看本机记录的分支。</p>
          <p v-else-if="loading && !remoteBranch" class="hint" role="status">正在读取本机分支…</p>
          <p v-else-if="!choices.length" class="hint" role="status">本机没有该远端的跟踪分支。请先在远端菜单中获取，再重新打开。</p>
          <template v-else>
            <p class="count" role="status">远端分支 <span class="tab-num">{{ filtered.length }} / {{ choices.length }}</span></p>
            <p v-if="!filtered.length" class="hint">没有匹配的分支，请换个关键词。</p>
            <div v-else :key="search" class="branch-list" role="radiogroup" aria-label="本机已有的远端分支">
              <label v-for="name in filtered.slice(0, limit)" :key="name" class="branch-option"
                :class="{ selected: name === remoteBranch }" :title="name">
                <input type="radio" name="git-link-upstream-branch" :value="name" :checked="name === remoteBranch"
                  @change="chooseBranch(name)" />
                <bdi class="mono">{{ name }}</bdi>
              </label>
              <button v-if="filtered.length > limit" type="button" class="btn ghost xs" @click="limit += batch">
                再显示 {{ Math.min(batch, filtered.length - limit) }} 个分支
              </button>
            </div>
          </template>
        </section>

        <section class="details" aria-label="关联预览" aria-live="polite" :aria-busy="loading">
          <dl class="tree">
            <dt>工作树</dt>
            <dd class="mono" dir="ltr">{{ source.root }}</dd>
          </dl>
          <div class="endpoint">
            <h3><GitBranch class="ic ic-sm" />本地分支</h3>
            <bdi class="mono">{{ source.branch }}</bdi>
            <p v-if="preview">本地 HEAD <code class="mono">{{ preview.head }}</code></p>
          </div>
          <div class="endpoint">
            <h3><Link2 class="ic ic-sm" />拟设上游</h3>
            <template v-if="preview">
              <bdi class="mono">{{ preview.upstream }}</bdi>
              <dl v-if="confirming" class="target">
                <dt>远端</dt><dd><bdi class="mono">{{ preview.remote }}</bdi></dd>
                <dt>远端分支</dt><dd><bdi class="mono">{{ preview.remoteBranch }}</bdi></dd>
              </dl>
              <p>上游提交 <code class="mono">{{ preview.target }}</code></p>
            </template>
            <p v-else-if="loading && remoteBranch" role="status">正在核对 <bdi class="mono">{{ remoteBranch }}</bdi> 的提交…</p>
            <p v-else>选择远端分支后，可核对两端的提交编号和领先、落后情况。</p>
          </div>
          <p v-if="preview" class="relation tab-num">
            本地分支
            <span><ArrowUp class="ic ic-xs" />领先 {{ preview.ahead }} 个提交</span>
            <span><ArrowDown class="ic ic-xs" />落后 {{ preview.behind }} 个提交</span>
          </p>
        </section>
      </div>

      <footer>
        <span v-if="applying" ref="progress" tabindex="-1" role="status">正在复核并写入本机仓库配置，请等待完成…</span>
        <span v-else>
          <strong v-if="previewLink">浏览器仅供预览，请在桌面应用中关联。</strong>
          只修改本机仓库配置，不同步提交，不改变暂存区或工作树文件。
        </span>
        <template v-if="confirming">
          <button ref="backButton" type="button" class="btn" :disabled="applying" @click="back">返回预览</button>
          <button type="button" class="btn primary" :disabled="!canConfirm" @click="confirm">
            <Link2 class="ic ic-sm" />{{ applying ? '关联中…' : '确认关联' }}
          </button>
        </template>
        <template v-else>
          <button type="button" class="btn" @click="close">{{ problem ? '关闭' : '取消' }}</button>
          <button v-if="problem" type="button" class="btn" :disabled="!canReload" @click="reload">
            <RefreshCw class="ic ic-sm" />重新读取
          </button>
          <button v-else ref="reviewButton" type="button" class="btn primary" :disabled="!canReview" @click="review">核对关联…</button>
        </template>
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* Portal 的外壳不携带父组件作用域，限定到这个弹窗覆盖通用表单尺寸。 */
:global(.link-upstream-dialog[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 0; padding: 0; overflow: hidden; color: var(--ink);
  width: min(794px, calc(100vw - 36px)); max-width: none; height: min(446px, calc(100vh - 44px));
  max-height: calc(100vh - 32px); font-size: 12px; line-height: 1.55;
}
:global(.link-upstream-dialog.compact[data-slot="dialog-content"]) { width: min(568px, calc(100vw - 32px)); height: auto; }
.link-header, .remote-field, .branch-option, .count, h3, .relation, .relation span, footer {
  display: flex; align-items: center; gap: 8px; min-width: 0;
}
.link-header, footer { flex: none; padding: 9px 14px; }
.title { font-size: 14px; font-weight: 600; }
.link-header .tag { margin-right: auto; }
.link-description { margin: 0; padding: 0 15px 10px; color: var(--ink-2); font-size: 12px; }
.link-body { display: grid; grid-template-columns: min(35%, 266px) minmax(0, 1fr); flex: 1; min-height: 0; border-top: 1px solid var(--line); }
.link-body.review { grid-template-columns: minmax(0, 1fr); flex: 0 1 auto; }
.picker, .details { min-width: 0; min-height: 0; padding: 12px 14px; }
.picker { display: flex; flex-direction: column; gap: 9px; border-right: 1px solid var(--line); }
.remote-field { white-space: nowrap; font-weight: 550; }
.remote-field select { flex: 1; font-weight: 400; text-overflow: ellipsis; }
.branch-search { position: relative; }
.branch-search .ic { position: absolute; left: 8px; top: 50%; transform: translateY(-50%); color: var(--ink-2); pointer-events: none; }
.branch-search input { padding-left: 28px; }
.branch-search input:disabled { opacity: .65; }
.count { justify-content: space-between; color: var(--ink-2); font-size: 11.5px; }
.branch-list, .details, .problem { overflow: auto; overscroll-behavior: contain; }
.branch-list { flex: 1; margin: -4px -5px 0; }
.branch-option { cursor: pointer; border-radius: var(--r-ctl); padding: 5px 7px; }
.branch-option:hover { background: var(--hover); }
.branch-option.selected { background: var(--sel-bg); }
.branch-option input { flex: none; accent-color: var(--accent); }
.branch-option bdi { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.branch-list button:focus-visible { outline-offset: -2px; }
.hint { color: var(--ink-2); }
.details, .problem { overflow-wrap: anywhere; user-select: text; padding: 14px 18px; }
.problem { border-top: 1px solid var(--line); }
.details dl { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 4px 12px; }
.details dt, .endpoint h3, .endpoint p, footer > span { color: var(--ink-2); }
.details dd { white-space: pre-wrap; }
.endpoint { border-top: 1px solid var(--line); margin-top: 12px; padding-top: 12px; }
.endpoint h3 { gap: 5px; font-size: 11.5px; font-weight: 500; }
.endpoint > bdi { display: block; margin-top: 3px; font-size: 14px; font-weight: 600; }
.endpoint p { margin-top: 5px; }
.endpoint code { margin-left: 6px; font-size: 11.6px; color: var(--ink); }
.target { margin-top: 7px; }
.relation { flex-wrap: wrap; gap: 5px 14px; margin-top: 14px; padding: 8px 10px; border-radius: var(--r-ctl); background: var(--island-alt); }
.relation span { gap: 4px; font-weight: 550; }
footer { justify-content: end; background: var(--island-alt); border-top: 1px solid var(--line); }
footer > span { margin-right: auto; user-select: text; font-size: 11.5px; }
footer strong { display: block; font-weight: 550; color: var(--warn-ink); }
footer button { flex: none; }
@media (max-width: 650px), (max-height: 510px) {
  /* 小窗口让两栏内容在按钮上方滚动，确认操作和等待状态始终可见。 */
  .link-body:not(.review) { overflow: auto; }
  .picker { min-height: 246px; }
  .link-body:not(.review) .details { overflow: visible; }
}
@media (max-width: 650px) {
  :global(.link-upstream-dialog:not(.compact)[data-slot="dialog-content"]) { height: min(668px, calc(100vh - 32px)); }
  .link-body:not(.review) { grid-template-columns: minmax(0, 1fr); grid-template-rows: 246px auto; }
  .picker { border: 0; border-bottom: 1px solid var(--line); }
  footer { flex-wrap: wrap; }
  footer > span { width: 100%; }
}
@media (max-width: 410px) {
  .link-header .tag { display: none; }
  .title { margin-right: auto; }
  .details, .problem { padding: 12px; }
}
</style>
