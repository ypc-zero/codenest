<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { ArrowRight, FastForward, GitCompare, RefreshCw, Upload, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import type { useGitAdvance } from '@/composables/useGitAdvance'
import type { HistoryFile } from '@/lib/gitHistory'
import GitDiffPreview from './GitDiffPreview.vue'
import GitMergePreview from './GitMergePreview.vue'

/** 控制器与工作台标签同寿命。父级正在读回时，即使预览仍可见也不能启动写入。 */
const props = defineProps<{ state: ReturnType<typeof useGitAdvance>; busy: boolean }>()
/** 弹窗由临时浮层打开，完成退出动画后交给父级恢复到长期存在的顶栏按钮。 */
const emit = defineEmits<{ restoreFocus: [] }>()
const {
  opened, checking, confirming, applying, preview, outgoing, publishing, action, pushPreview, pushSummary, total, problem, commits, hasMore, paging, pageError,
  comparingBranch, diverged, side: selectedSide, comparison, switchSide,
  canPreviewMerge, mergePanel, mergeDetails, canMerge, checkMerge, dismissMerge,
  net, files, listing, listError, commit, canConfirm, inspect, more, listFiles, showFile, review, back, confirm, close,
  pushBlock, cancelling, cancelProblem, cancelPush,
} = props.state
const { selected, parent, detail, detailLoading, detailError, file, diff, diffLoading, diffError,
  clearCommit, clearFile, selectCommit } = commit

/** 标题保留打开时的入口名称，分叉的浏览侧由独立的选择器说明。 */
const title = computed(() => comparingBranch.value ? '分支比较' : outgoing.value ? action.value + '预览' : '上游预览')
/** 本地分支也可以是合入来源，用检出状态区分两端。 */
const source = computed(() => comparingBranch.value ? '所选分支' : '上游')
/** 当前分支与所选本地分支可能同属本机。 */
const receiver = computed(() => comparingBranch.value ? '当前分支' : '本地')
/** 二次确认直接命名即将执行的操作，便于键盘和读屏用户辨认。 */
const confirmTitle = computed(() => mergeDetails.value?.start ? '确认发起合并' : mergePanel.value ? '确认创建合并提交' : '确认' + action.value)
/** 预览和确认都明确说明联网后的限制，不能依据本地记录断言远端不存在该分支。 */
const publishPolicy = '只新建同名分支，远端若已存在将拒绝，成功后设置上游。'
/** 标题、文件和补丁一起跟随浏览侧，写入方向只看原始预检。 */
const side = computed(() => selectedSide.value === 'local' ? receiver.value : source.value)
/** 方向键切到左侧时聚焦本地按钮，原生按钮同时保留 Tab、空格和回车操作。 */
const localSide = ref<HTMLButtonElement>()
/** 右侧按钮与上游历史对应，切换后仍可继续使用方向键。 */
const upstreamSide = ref<HTMLButtonElement>()
/** 退出预检时回到原入口，保留当前历史方向与键盘浏览位置。 */
const mergeTrigger = ref<HTMLButtonElement>()
/** 开始或重试后先聚焦只读的返回操作，连续回车不会重复发送请求。 */
const mergeBack = ref<HTMLButtonElement>()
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
const base = computed(() => selected.value ? parent.value : publishing.value ? null : comparison.value?.base)
/** 选中单次提交只改变文件区的比较终点，顶栏始终展示预检时的完整端点。 */
const target = computed(() => selected.value?.oid ?? comparison.value?.target)
/** 默认展示全量比较。无法唯一确定共同祖先时只能按提交阅读。 */
const unavailable = computed(() => !selected.value && !comparison.value?.base)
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
  if (mergeDetails.value?.start) return '正在保护原件并发起合并…'
  if (mergePanel.value) return '正在复核并创建本地合并提交…'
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

/** 方向键移动焦点并直接切换，切换时只读固定快照，不重新获取或预检。 */
function focusSide(next: 'local' | 'upstream') {
  /** 按钮会在工作树刷新或弹窗关闭时卸载，旧事件不得再触发查询。 */
  const button = next === 'local' ? localSide.value : upstreamSide.value
  if (!button || button.disabled) return
  button.focus()
  void switchSide(next)
}

/** 按原比较方式重试清单，不改动实际分支，也不自动进入确认。 */
function retryFiles() {
  if (selected.value) void selectCommit(selected.value, parent.value)
  else void listFiles()
}

/** 合并确认逐层退回预检、比较和工作台。写入中不撤下正在核对的快照。 */
function escape(event: KeyboardEvent) {
  if (event.isComposing || applying.value || confirming.value || mergePanel.value) event.preventDefault()
  if (event.isComposing || applying.value) return
  if (confirming.value) back()
  else if (mergePanel.value) dismissMerge()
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
// 结果到达时不抢焦点。重新预览会卸载整个分叉区，此时关闭按钮仍可用。
watch(mergePanel, async panel => {
  if (panel && panel.status !== 'loading') return
  await nextTick()
  if (!opened.value) return
  /** 离开预检后快照可能已失效，不能把焦点落到卸载的入口。 */
  const control = panel ? mergeBack.value : mergeTrigger.value ?? dismiss.value
  control?.focus()
})
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && close()">
    <DialogContent class="advance-dialog"
      :class="{ compact: confirming || !total, 'push-dialog': outgoing, 'publish-dialog': publishing, 'fork-dialog': diverged }"
      :show-close-button="false" @escape-key-down="escape"
      @open-auto-focus.prevent="applying ? focusPanel() : nextTick(() => dismiss?.focus())"
      @close-auto-focus.prevent="emit('restoreFocus')"
      @interact-outside="(applying || confirming) && $event.preventDefault()">
      <header class="advance-header">
        <Upload v-if="outgoing && !diverged" class="ic" />
        <GitCompare v-else class="ic" />
        <DialogTitle class="title">{{ confirming ? confirmTitle : title }}</DialogTitle>
        <span class="tag outline">{{ diverged ? (confirming || canMerge ? '分叉 · 本地合并' : '分叉 · 只读') : '本地记录' }}</span>
        <button v-if="!confirming" type="button" class="btn ghost xs refresh" :disabled="checking || busy" @click="inspect(true)">
          <RefreshCw class="ic ic-xs" :class="{ 'animate-spin': checking }" />重新预览
        </button>
        <button ref="dismiss" class="btn ghost xs icon" type="button" :aria-label="'关闭' + title" :disabled="applying" @click="close">
          <X class="ic ic-sm" />
        </button>
      </header>
      <DialogDescription class="sr-only">
        {{ confirming && mergeDetails?.start ? '核对两个提交与保护范围。确认后写入工作树和索引，不创建提交。'
          : comparingBranch ? '离线比较两个分支的独有提交。确认后将所选分支并入当前分支。'
          : confirming && mergePanel ? '核对两个父提交和身份。确认后在本地创建合并提交，不推送。'
          : diverged ? '分支已分叉。可分别查看本地和上游的独有提交，仅使用本机记录。'
          : publishing ? '核对本分支的可达历史和最终文件。确认发布后才会连接远端。'
          : outgoing ? '核对本地独有的提交和文件变化。确认推送后才会连接远端。' : '查看本地已有的上游提交和文件变化。只有再次确认才会更新分支和工作树。' }}
      </DialogDescription>

      <p v-if="problem" class="notice error" role="alert">{{ problem }}</p>
      <p v-else-if="!preview" class="notice" role="status">{{ outgoing ? '正在核对' + action + '目标和本地提交…' : '正在核对' + source + '和工作区…' }}</p>
      <template v-else-if="confirming">
        <section v-if="mergeDetails" class="confirm-scope merge-confirm" aria-label="本地合并确认" tabindex="0">
          <p>将{{ source }} <bdi class="mono">{{ preview.upstream }}</bdi> 并入当前分支 <bdi class="mono">{{ preview.branch }}</bdi>。
            <strong v-if="mergeDetails.start">预计有冲突。先备份原件和索引，再更新工作树与暂存区。{{ comparingBranch ? '仅在本地操作，不会提交。' : '不会提交或推送。' }}请在改动页处理实际冲突。</strong>
            <span v-else>仅在本地创建双亲合并提交，更新当前分支、索引和工作树，<strong>{{ comparingBranch ? '不会连接远端' : '不会推送' }}</strong>。</span></p>
          <dl>
            <dt>工作树</dt><dd class="mono" dir="ltr">{{ preview.root }}</dd>
            <dt>第一父提交 · 本地</dt><dd class="mono" dir="ltr">{{ preview.comparison.head }}</dd>
            <dt>第二父提交 · {{ source }}</dt><dd class="mono" dir="ltr">{{ preview.comparison.target }}</dd>
            <template v-if="mergeDetails.start">
              <dt>明文备份</dt><dd class="mono"><bdi>{{ mergeDetails.backup }}</bdi></dd>
            </template>
            <template v-else>
            <dt>作者</dt><dd><bdi>{{ mergeDetails.author }}</bdi></dd>
            <dt>提交者</dt><dd><bdi>{{ mergeDetails.committer }}</bdi></dd>
            <dt>提交说明</dt><dd><bdi>{{ mergeDetails.message }}</bdi></dd>
            </template>
          </dl>
          <div>
            <strong>{{ mergeDetails.start ? '预计影响及保护范围' : '相对本地 HEAD 的预计净变化' }} · {{ mergeDetails.paths.length }} 条</strong>
            <ul v-if="mergeDetails.paths.length">
              <li v-for="(path, index) in mergeDetails.paths" :key="index"><bdi class="mono" dir="ltr">{{ path }}</bdi></li>
            </ul>
            <p v-else>没有文件净变化，仍会创建合并提交。</p>
          </div>
        </section>
        <section v-else-if="pushPreview" class="confirm-scope">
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
            {{ comparingBranch ? '的固定提交' : '已获取的提交' }}。共引入 <strong>{{ preview.behind }}</strong> 个提交，更新 <strong>{{ net?.length }}</strong> 个文件。</p>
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
          <button v-else ref="cancelReview" type="button" class="btn" :disabled="applying" @click="back">{{ mergePanel ? '返回预检' : '返回预览' }}</button>
          <button type="button" class="btn primary" :class="{ 'merge-apply': mergePanel }" :disabled="busy || !canConfirm" @click="confirm">
            <Upload v-if="outgoing" class="ic ic-sm" />
            <GitCompare v-else-if="mergePanel" class="ic ic-sm" />
            <FastForward v-else class="ic ic-sm" />{{ applying ? action + '中…' : confirmTitle }}
          </button>
        </footer>
      </template>
      <template v-else>
        <template v-if="diverged || comparingBranch">
          <dl class="ends fork-ends" :aria-label="comparingBranch ? '分支比较端点' : '分叉比较端点'">
            <dt>本地 HEAD</dt>
            <dd><code dir="ltr">{{ localOid }}</code><bdi class="mono" :title="preview.branch">{{ preview.branch }}</bdi></dd>
            <dt>{{ source }}</dt>
            <dd><code dir="ltr">{{ upstreamOid }}</code><bdi class="mono" :title="preview.upstream">{{ preview.upstream }}</bdi></dd>
            <dt>共同祖先</dt>
            <dd><code v-if="preview.comparison.base" dir="ltr">{{ preview.comparison.base }}</code>
              <span v-else>无法确定唯一的共同祖先，两侧仅可按提交查看。</span></dd>
          </dl>
          <div v-if="!diverged" class="fork-controls">
            <span>当前分支独有 {{ preview.ahead }} · 所选分支独有 {{ preview.behind }}</span>
            <span>{{ preview.behind ? '离线比较 · 将所选分支并入当前分支' : preview.ahead ? '当前分支已包含所选提交，无需合入。' : '两个分支指向同一提交。' }}</span>
          </div>
          <div v-else-if="mergePanel" class="fork-controls">
            <button ref="mergeBack" type="button" class="btn xs" @click="dismissMerge">
              {{ mergePanel.status === 'loading' ? '取消显示' : '返回比较' }}
            </button>
            <button v-if="mergePanel.status !== 'loading'" type="button" class="btn ghost xs"
              :disabled="busy || !canPreviewMerge" @click="checkMerge"><RefreshCw class="ic ic-xs" />重新检查</button>
          </div>
          <div v-else class="fork-controls">
            <div v-if="preview.reverse" class="seg comparison-sides" role="group" aria-label="选择独有历史"
              @keydown.left.prevent="focusSide('local')" @keydown.right.prevent="focusSide('upstream')">
              <button ref="localSide" class="side-local" type="button" :class="{ active: selectedSide === 'local' }"
                :aria-pressed="selectedSide === 'local'" :disabled="busy" @click="switchSide('local')">
                {{ receiver }}独有 <span class="tab-num">{{ preview.ahead }}</span>
              </button>
              <button ref="upstreamSide" class="side-upstream" type="button" :class="{ active: selectedSide === 'upstream' }"
                :aria-pressed="selectedSide === 'upstream'" :disabled="busy" @click="switchSide('upstream')">
                {{ source }}独有 <span class="tab-num">{{ preview.behind }}</span>
              </button>
            </div>
            <span v-else>当前仅可查看{{ side }}独有的历史。</span>
            <span>单侧比较不预测冲突。</span>
            <button v-if="canPreviewMerge" ref="mergeTrigger" type="button" class="btn xs merge-trigger"
              :disabled="busy" @click="checkMerge">合并预检</button>
          </div>
        </template>
        <div v-else class="ends">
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
        <section v-if="pushPreview && !diverged" class="push-target" :aria-label="action + '目标'">
          <p>{{ action }}至 <bdi class="mono">{{ pushPreview.remote }}</bdi> · <bdi>{{ pushPreview.endpoint }}</bdi> ·
            <bdi class="mono">{{ pushPreview.destination }}</bdi></p>
          <p v-if="publishing" class="local-target">
            <span>工作树 <bdi class="mono" dir="ltr">{{ pushPreview.root }}</bdi></span>
            <span>本地 HEAD <code>{{ localOid }}</code></span>
          </p>
          <p v-if="publishing">{{ publishPolicy }}</p>
          <p role="status">{{ pushSummary }}</p>
        </section>
        <GitMergePreview v-if="mergePanel" :view="preview" :panel="mergePanel" />
        <div v-else-if="total" :key="selectedSide" class="comparison">
          <section class="commits" :aria-label="publishing ? '本地可达提交' : side + '独有提交'">
            <button v-if="comparison?.base" class="summary" :aria-pressed="!selected" type="button" @click="clearCommit">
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
              <strong>{{ selected ? '本次提交' : unavailable ? '按提交查看' : publishing ? '最终文件' : diverged ? '从共同祖先比较' : '全部文件变化' }}</strong>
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
            <p v-else-if="!files.length" class="notice" role="status">{{ publishing && !selected ? '本地 HEAD 的文件树为空。'
              : diverged && !selected ? side + '与共同祖先之间没有文件净变化。' : '两端文件内容一致。' }}</p>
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
          <span v-if="canMerge && mergeDetails?.start">预检未写入仓库。下一步核对保护范围，确认后才产生实际冲突。</span>
          <span v-else-if="canMerge">预检未写入仓库。下一步核对提交和身份，确认后才在本地合并。</span>
          <span v-else-if="mergePanel">仅供查看。预检不会写入仓库。</span>
          <span v-else-if="canPreviewMerge">双方已分叉，无法快进。合并预检仅模拟将{{ source }}并入当前分支，不写入仓库。</span>
          <span v-else-if="preview.blockedReason || pushBlock" :class="{ warning: total }" role="status">{{ preview.blockedReason || pushBlock }}</span>
          <span v-else-if="diverged" class="warning" role="status">双方已分叉，只能查看历史和文件变化。</span>
          <span v-else-if="listError || pageError || (outgoing && (detailError || diffError))" class="warning">请先重新读取完整的{{ title }}。</span>
          <span v-else-if="publishing">仅查看本机记录，确认发布后才会连接远端。</span>
          <span v-else-if="outgoing">仅比较本机记录，远端可能已有新提交。</span>
          <span v-else-if="comparingBranch && (!preview.behind || !preview.token)">仅比较本机记录，不连接远端。</span>
          <span v-else>仅比较本机记录。确认后将快进整个分支。</span>
          <button class="btn" type="button" @click="close">关闭</button>
          <button v-if="canMerge" ref="enterReview" type="button" class="btn primary merge-review" :disabled="busy" @click="review">
            <GitCompare class="ic ic-sm" />{{ mergeDetails?.start ? '发起合并…' : '创建合并提交…' }}
          </button>
          <button v-else-if="!diverged && (outgoing || preview.token) && (!comparingBranch || preview.behind)" ref="enterReview" type="button" class="btn primary" :disabled="!canConfirm" @click="review">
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
/* 桌面宽度尽量让两个 SHA-256 父提交各占一行。窄窗仍允许在标识内换行。 */
:global(.advance-dialog.fork-dialog.compact[data-slot="dialog-content"]) { width: min(680px, calc(100vw - 32px)); }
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
/* 三个完整标识始终可选中复制，切到单次提交或改选父提交也不会替换这里的端点。 */
.fork-ends { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: 2px 14px; margin: 0; padding-block: 8px 5px; }
.fork-ends dd { display: grid; grid-template-columns: minmax(0, max-content) minmax(78px, 1fr); align-items: baseline; gap: 12px; min-width: 0; margin: 0; }
.fork-ends code { overflow-wrap: anywhere; color: var(--ink); user-select: all; }
.fork-ends bdi { min-width: 0; max-width: none; color: var(--ink-2); }
.fork-controls { display: flex; flex: none; flex-wrap: wrap; align-items: center; gap: 5px 12px; padding: 3px 14px 8px; color: var(--ink-2); }
.merge-trigger { margin-left: auto; }
.fork-controls .btn:focus-visible { outline: 2px solid var(--accent); outline-offset: 1px; }
.comparison-sides button { height: 25px; padding-inline: 10px; gap: 6px; font-size: 12px; }
.comparison-sides button.active { box-shadow: inset 0 -2px var(--accent), var(--shadow-xs); }
.comparison-sides button:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
.comparison-sides .tab-num { font-size: 11px; }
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
.merge-confirm li { padding-block: 4px; border-bottom: 1px solid var(--line); white-space: pre-wrap; font-size: 12px; }
.merge-confirm:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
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
  /* 小窗双栏改为上下排列后，优先用剩余高度保留可见的补丁与关闭入口。 */
  :global(.advance-dialog.fork-dialog:not(.compact)[data-slot="dialog-content"]) { height: min(804px, calc(100vh - 32px)); }
  .fork-ends { gap: 4px 8px; align-items: start; padding-inline: 12px; }
  .fork-ends dd { display: flex; flex-direction: column-reverse; gap: 0; }
  .fork-ends bdi { max-width: 100%; }
  .fork-controls { padding-inline: 12px; }
  .comparison-sides { width: 100%; }
  .comparison-sides button { flex: 1; justify-content: center; height: 28px; }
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
  .fork-ends code { font-size: 11px; }
  .confirm-scope { padding: 12px; gap: 10px; }
  .confirm-scope dl { grid-template-columns: minmax(0, 1fr); gap: 2px; }
  .confirm-scope dt:not(:first-child) { margin-top: 5px; }
}
@media (min-width: 641px) and (max-width: 748px) {
  .incoming time { display: none; }
}
</style>
