<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { useGitConflictDraft, type ConflictPreviewProps } from '@/composables/useGitConflictDraft'
import type { GitConflictDetail, GitConflictStage, GitDiff } from '@/lib/git'
import { supportsConflictWrite, type GitConflictChoice } from '@/lib/gitConflictWrite'
import GitDiffPreview from './GitDiffPreview.vue'

/** 工作台明确开放核对时才提供入口，独立预览默认只读。 */
const props = defineProps<ConflictPreviewProps & {
  /** 当前为可交互的桌面普通合并现场。 */ writable?: boolean
  /** 桌面正在读取当前文件的写回或还原差异。 */ reviewing?: boolean
}>()
/** 交给父级的只有原详情身份和选择，无需传递拼接后的正文。 */
const emit = defineEmits<{
  /** null 表示检查原件，写回只能传复核成功的选项。 */ review: [detail: GitConflictDetail, choices: GitConflictChoice[] | null]
  /** 改选或离开当前版本时撤回在途核对。 */ cancelReview: []
  /** 原文复核失败，要求工作台撤下失效详情。 */ stale: [detail: GitConflictDetail, reason: string]
}>()
/** 受限阶段和非文本文件始终保留只读预览。 */
const canReview = computed(() => props.writable && !!props.expected && supportsConflictWrite(props.detail))
/** 所有选择只存在于当前组件实例，销毁后不接收复核响应。 */
const { draft, index, block, choice, pending, result, verifiedChoices, checking, error, choose, hideResult, previewResult } = useGitConflictDraft(props)
onUnmounted(hideResult)
// 改选后即使立刻选回相同结果也不得复用旧票据。原文失效时重读整份详情。
watch(result, () => emit('cancelReview'), { flush: 'sync' })
watch(error, reason => { if (reason) emit('stale', props.detail, reason) }, { flush: 'sync' })

/** Git 未合并状态描述的是当前路径，可能与其他路径的改名有关。 */
const descriptions: Record<GitConflictDetail['code'], string> = {
  /** 两侧都有内容，且有共同基底。 */ UU: '两侧都修改了此路径',
  /** 两侧各自添加了同一路径。 */ AA: '两侧都新增了此路径',
  /** 只有基底仍记录此路径。 */ DD: '两侧都删除了此路径',
  /** 只有第 2 阶段存在。 */ AU: '仅第 2 阶段新增了此路径',
  /** 只有第 3 阶段存在。 */ UA: '仅第 3 阶段新增了此路径',
  /** 基底和第 2 阶段存在。 */ UD: '第 2 阶段修改，第 3 阶段删除',
  /** 基底和第 3 阶段存在。 */ DU: '第 2 阶段删除，第 3 阶段修改',
}
/** 试选使用工作区标记原文，工作区差异使用组合补丁，索引完整版本按阶段编号定位。 */
type Source = 'working' | 'draft' | GitConflictStage['stage']
/** 入口文案以 Git 阶段命名，避免暗示固定的本地和远端关系。 */
const labels: Record<Source, string> = {
  /** 工作区原文中由标记分隔的片段。 */ draft: '逐块试选',
  /** 工作区相对索引各侧的差异。 */ working: '工作区差异',
  /** 合并所依据的共同祖先版本。 */ 1: '共同基底',
  /** Git 的 ours 侧。 */ 2: '第 2 阶段',
  /** Git 的 theirs 侧。 */ 3: '第 3 阶段',
}

/** 缺失的阶段不生成选项。工作区即使只有说明，也始终允许用户切回核对。 */
const sources = computed<Source[]>(() => {
  /** 只在可试选时增加入口，缺失索引版本仍按原顺序跳过。 */
  const items: Source[] = ['working', ...props.detail.stages.map(item => item.stage)]
  if (draft.value) items.unshift('draft')
  return items
})

/** 不把无内容的补丁或仅指出未合并路径的占位行当作首选内容。 */
function readable(diff: GitDiff) {
  return (diff.kind === 'text' || diff.kind === 'patch') && !!diff.content.trim()
    && !diff.content.includes('\0') && !(diff.kind === 'patch' && /^\* Unmerged path [^\n]+\n?$/.test(diff.content))
}

/** 可逐块试选时直接展示第一块，否则优先看工作区差异，再回退到实际存在的索引侧。 */
function initialSource(detail: GitConflictDetail): Source {
  if (draft.value) return 'draft'
  if (readable(detail.working)) return 'working'
  /** DD 只有基底，其他状态始终从实际存在的两个操作侧中选取。 */
  const sides = detail.stages.filter(item => item.stage !== 1)
  /** 同一优先级内保留接口给出的阶段顺序。 */
  const versions = sides.length ? sides : detail.stages
  return versions.find(item => readable(item.preview))?.stage
    ?? versions.find(item => item.preview.kind === 'text' && !item.preview.content.includes('\0'))?.stage
    ?? (detail.working.kind === 'notice' ? versions[0]?.stage : null)
    ?? 'working'
}

/** 切换路径或重读同一路径时重新选择可用的版本。 */
const source = ref<Source>(initialSource(props.detail))
watch(() => props.detail, detail => { source.value = initialSource(detail) })
// 离开试选页后再次查看完整结果需要重新核对，逐块选择仍可用于对照各阶段。
watch(source, () => {
  emit('cancelReview')
  hideResult()
}, { flush: 'sync' })
/** 选中工作区时没有索引对象，不能沿用上一阶段的模式或标识。 */
const stage = computed(() => props.detail.stages.find(item => item.stage === source.value))
/** 对二进制仅展示说明，即使错误载荷包含原始字节也不交给文本渲染器。 */
const preview = computed<GitDiff>(() => {
  /** 工作区和阶段使用同一份只读预览协议。 */
  const diff = stage.value?.preview ?? props.detail.working
  if (diff.kind === 'binary' || diff.content.includes('\0')) {
    return { kind: 'binary', content: '二进制文件或非 UTF-8 文本，请在对应工具中查看。' }
  }
  return diff
})

/** 版本与冲突块共用首尾键及循环方向键，保留修饰键组合和代码区滚动。 */
function destination(event: KeyboardEvent, current: number, count: number) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey || current < 0
    || !(event.target instanceof HTMLButtonElement)) return
  /** 只有识别到导航键才阻止浏览器默认行为。 */
  let next: number
  if (event.key === 'Home') next = 0
  else if (event.key === 'End') next = count - 1
  else if (event.key === 'ArrowLeft') next = (current + count - 1) % count
  else if (event.key === 'ArrowRight') next = (current + 1) % count
  else return
  event.preventDefault()
  return next
}

/** 方向键循环浏览已有选项，首尾键直接定位。普通按钮同时保留 Tab、空格与回车行为。 */
function navigate(event: KeyboardEvent) {
  /** 只处理当前按钮组内的按键，避免劫持下方文件预览的滚动。 */
  const buttons = (event.currentTarget as HTMLElement).querySelectorAll('button')
  /** 从当前焦点而非已选项起算，支持先用 Tab 移动后再按方向键。 */
  const focused = Array.from(buttons).indexOf(event.target as HTMLButtonElement)
  /** 只有当前快照存在的阶段会出现在按钮组里。 */
  const next = destination(event, focused, buttons.length)
  if (next === undefined) return
  source.value = sources.value[next]
  buttons[next].focus()
}

/** 撤销会禁用当前按钮，切到无基底的块也会移除按钮。先把焦点转到始终存在的上半段。 */
function focusFirst(event: Event) {
  (event.target as HTMLElement).closest('.draft-parts')?.querySelector<HTMLButtonElement>('[data-choice="first"]')?.focus()
}

/** 在当前按钮上切块，焦点所在选项即将消失或禁用时仍允许继续导航。 */
function navigateBlock(event: KeyboardEvent) {
  if (!draft.value) return
  /** 导航以当前块为起点，不以试选按钮的排列次序为起点。 */
  const next = destination(event, index.value, draft.value.blocks.length)
  if (next === undefined) return
  /** 撤销入口没有对应的片段值。 */
  const side = (event.target as HTMLButtonElement).dataset.choice
  if (!side || (side === 'base' && draft.value.blocks[next].base === null)) focusFirst(event)
  index.value = next
}
</script>

<template>
  <section class="conflict-preview" aria-label="冲突详情">
    <div class="conflict-info">
      <div class="conflict-kind">
        <strong class="mono">{{ detail.code }}</strong>
        <b>{{ descriptions[detail.code] }}</b>
        <span class="tag">{{ canReview ? '索引未合并' : '只读' }}</span>
      </div>
      <p v-for="rename in detail.renames" :key="JSON.stringify([rename.stage, rename.from, rename.to])" class="conflict-rename">
        {{ labels[rename.stage] }}改名
        <span class="mono">{{ rename.from }}</span> → <span class="mono">{{ rename.to }}</span>
      </p>
      <p v-if="detail.renameNote" class="conflict-note">{{ detail.renameNote }}</p>
      <p v-if="source === 'draft'">上半、下半按工作区标记划分。预览仅对应本次快照，不写入文件或索引。</p>
      <p v-else>第 2、3 阶段（ours / theirs）不固定对应本地和远端。合并时分别是当前 HEAD 和并入的一侧，变基时分别是新基线（含已重放的提交）和正在重放的提交。</p>
      <p v-if="!draft && detail.draftNote" class="conflict-note">{{ detail.draftNote }}</p>
      <div v-if="canReview && !detail.draft" class="restore-action">
        <button type="button" class="btn xs" data-conflict-review="restore" aria-haspopup="dialog"
          :aria-disabled="reviewing" @click="!reviewing && emit('review', detail, null)">
          {{ reviewing ? '检查原件中…' : '检查并还原写回前原件' }}
        </button>
        <span>先检查备份并核对差异，确认后才还原。</span>
      </div>
    </div>
    <div class="conflict-toolbar">
      <div class="seg" role="group" aria-label="冲突预览版本" title="左右方向键切换版本，Esc 返回文件列表" @keydown="navigate">
        <button v-for="item in sources" :key="item" type="button" :class="{ active: source === item }"
          :aria-pressed="source === item" :data-source="item" @click="source = item">{{ labels[item] }}</button>
      </div>
      <span v-if="stage" class="mono conflict-object" :title="'文件模式 ' + stage.mode + ' · 对象 ' + stage.oid">
        {{ stage.mode }} · {{ stage.oid.slice(0, 10) }}
      </span>
      <span v-else-if="source === 'working' && preview.kind === 'patch' && preview.content.includes('@@@ ')" class="conflict-object">前两列分别对照第 2、3 阶段</span>
    </div>
    <section v-if="source === 'draft' && draft && block" class="draft" aria-label="逐块试选">
      <div class="draft-bar">
        <div class="draft-nav" role="group" aria-label="冲突块导航" title="左右方向键切换冲突块，Home / End 跳到首尾" @keydown="navigateBlock">
          <button type="button" class="btn xs" :disabled="draft.blocks.length === 1"
            @click="index = (index + draft.blocks.length - 1) % draft.blocks.length">上一块</button>
          <b aria-live="polite">{{ index + 1 }} / {{ draft.blocks.length }} · 第 {{ block.line }} 行</b>
          <button type="button" class="btn xs" :disabled="draft.blocks.length === 1"
            @click="index = (index + 1) % draft.blocks.length">下一块</button>
        </div>
        <span role="status">待选 {{ pending }}</span>
        <!-- 复核期间保留按钮焦点，重复触发由 previewResult 拦截，Esc 仍可回到文件。 -->
        <button type="button" class="btn xs primary" :disabled="!!pending" :aria-disabled="!!pending || checking" @click="previewResult">
          {{ checking ? '核对中…' : result === null ? '预览完整结果' : '重新核对' }}
        </button>
      </div>
      <p v-if="error" class="conflict-note" role="alert">{{ error }}</p>
      <div class="draft-parts" role="group" aria-label="当前块选择" @keydown="navigateBlock">
        <template v-for="side in (['first', 'second', 'base'] as const)" :key="side">
          <template v-if="block[side] !== null">
            <button type="button" class="btn xs" :data-choice="side" :aria-pressed="choice === side" @click="choose(side)">
              {{ side === 'first' ? '上半' : side === 'second' ? '下半' : '基底' }}
            </button>
            <pre v-if="block[side]" :key="index" tabindex="0" class="mono">{{ block[side] }}</pre>
            <span v-else class="empty-part">空段</span>
          </template>
        </template>
        <div class="draft-actions">
          <button type="button" class="btn xs" data-choice="both" :aria-pressed="choice === 'both'" @click="choose('both')">上半 + 下半</button>
          <button type="button" class="btn xs" data-choice="reverse" :aria-pressed="choice === 'reverse'" @click="choose('reverse')">下半 + 上半</button>
          <button type="button" class="btn xs ghost" :disabled="!choice" @click="focusFirst($event); choose(null)">撤销选择</button>
        </div>
      </div>
      <template v-if="result !== null">
        <div class="result-title">
          <strong role="status">完整结果 · 仅本次快照</strong>
          <button v-if="canReview && verifiedChoices" type="button" class="btn xs primary" data-conflict-review="write"
            aria-haspopup="dialog" :aria-disabled="reviewing" @click="!reviewing && verifiedChoices && emit('review', detail, verifiedChoices)">
            {{ reviewing ? '核对中…' : '查看写回差异' }}
          </button>
        </div>
        <div v-if="result !== ''" class="diff-view" tabindex="0" aria-label="完整结果"><pre class="mono">{{ result }}</pre></div>
        <p v-else class="diff-notice">这是一个空文件。</p>
      </template>
    </section>
    <GitDiffPreview v-else :key="source" :diff="preview" />
  </section>
</template>

<style scoped>
/* 窄窗允许说明和工具条一起滚动，始终给文件内容留出可操作的高度。 */
.conflict-preview { display: flex; flex-direction: column; min-height: 0; flex: 1; overflow: auto; font-size: 11.7px; }
.conflict-info { flex: none; padding: 8px 11px 0; line-height: 1.55; color: var(--ink-2); overflow-wrap: anywhere; }
.conflict-kind { display: flex; align-items: center; flex-wrap: wrap; gap: 4px 7px; color: var(--ink); }
.conflict-kind strong { padding: 0 5px; background: var(--danger-bg); color: var(--danger-ink); border-radius: var(--r-chip); }
.conflict-kind b { font-weight: 600; }
.conflict-kind .tag { margin-left: auto; }
.conflict-info p { margin: 4px 0 0; }
.conflict-rename .mono { color: var(--ink); white-space: pre-wrap; user-select: text; }
.conflict-note { color: var(--warn-ink); white-space: pre-wrap; }
.conflict-toolbar { display: flex; align-items: center; flex-wrap: wrap; flex: none; gap: 4px 8px; padding: 7px 11px; border-bottom: 1px solid var(--line); }
.conflict-toolbar .seg { flex-wrap: wrap; min-width: 0; }
/* 与分叉两端的切换器保持一致，深色下也能区分选中版本和当前键盘焦点。 */
.conflict-toolbar .seg button.active { box-shadow: inset 0 -2px var(--accent), var(--shadow-xs); }
.conflict-toolbar .seg button:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
.conflict-object { color: var(--ink-2); font-size: 11px; user-select: text; }
.conflict-preview :deep(.diff-view) { min-height: min(126px, 60%); }
.conflict-preview :deep(.diff-notice) { min-height: min-content; }
/* 试选与结果共用右栏滚动容器。限制单个片段高度，长行仍可独立横向滚动。 */
.draft { display: flex; flex: 1 0 auto; flex-direction: column; min-width: 0; }
.draft-bar, .draft-nav, .draft-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 5px 8px; }
.draft-bar { padding: 8px 11px; color: var(--ink-2); }
.draft-nav { margin-right: auto; color: var(--ink); }
.draft-nav b { font-weight: 600; font-variant-numeric: tabular-nums; }
.draft .conflict-note { margin: 0 11px 6px; overflow-wrap: anywhere; }
.draft-parts { display: grid; grid-template-columns: auto minmax(0, 1fr); align-items: start; gap: 5px 8px; padding: 0 11px 8px; }
.draft-parts button[aria-pressed="true"] { color: var(--accent-ink); background: var(--accent); }
.draft pre { margin: 0; padding: 3px 8px; user-select: text; white-space: pre; tab-size: 4; line-height: 1.5; }
.draft-parts pre { max-height: 15vh; overflow: auto; border-left: 2px solid var(--line); background: var(--island); }
.draft-parts button[aria-pressed="true"] + pre { border-color: var(--accent); }
.empty-part { align-self: center; color: var(--ink-2); }
.draft-actions { grid-column: 1 / -1; margin-top: 2px; }
.result-title, .restore-action { display: flex; flex-wrap: wrap; align-items: center; gap: 5px 9px; }
.restore-action { margin-top: 7px; }
.result-title { padding: 6px 11px; border-block: 1px solid var(--line); }
.result-title strong { margin-right: auto; font-weight: 600; }
.draft .diff-view { flex: auto; padding: 3px; }
</style>
