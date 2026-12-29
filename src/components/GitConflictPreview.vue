<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import type { GitConflictDetail, GitConflictStage, GitDiff } from '@/lib/git'
import GitDiffPreview from './GitDiffPreview.vue'

/** 展示工作台已核对路径和版本的单次查询结果，控件只切换本地视图。 */
const props = defineProps<{
  /** 同一路径对应的全部可用版本和历史证据。 */ detail: GitConflictDetail
}>()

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
/** 工作区是组合差异，索引阶段是完整版本，编号不依赖数组下标。 */
type Source = 'working' | GitConflictStage['stage']
/** 入口文案以 Git 阶段命名，避免暗示固定的本地和远端关系。 */
const labels: Record<Source, string> = {
  /** 工作区相对索引各侧的差异。 */ working: '工作区差异',
  /** 合并所依据的共同祖先版本。 */ 1: '共同基底',
  /** Git 的 ours 侧。 */ 2: '第 2 阶段',
  /** Git 的 theirs 侧。 */ 3: '第 3 阶段',
}

/** 缺失的阶段不生成选项。工作区即使只有说明，也始终允许用户切回核对。 */
const sources = computed<Source[]>(() => ['working', ...props.detail.stages.map(item => item.stage)])

/** 不把无内容的补丁或仅指出未合并路径的占位行当作首选内容。 */
function readable(diff: GitDiff) {
  return (diff.kind === 'text' || diff.kind === 'patch') && !!diff.content.trim()
    && !diff.content.includes('\0') && !(diff.kind === 'patch' && /^\* Unmerged path [^\n]+\n?$/.test(diff.content))
}

/** 优先看工作区差异。两侧只剩空文件或受限内容时也保留该侧提示，不能让旧基底看起来像现有内容。 */
function initialSource(detail: GitConflictDetail): Source {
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

/** 方向键循环浏览已有选项，首尾键直接定位。普通按钮同时保留 Tab、空格与回车行为。 */
function navigate(event: KeyboardEvent) {
  if (event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return
  /** 只处理当前按钮组内的按键，避免劫持下方文件预览的滚动。 */
  const buttons = (event.currentTarget as HTMLElement).querySelectorAll('button')
  /** 从当前焦点而非已选项起算，支持先用 Tab 移动后再按方向键。 */
  const index = Array.from(buttons).indexOf(event.target as HTMLButtonElement)
  if (index < 0) return
  /** 只有当前快照存在的阶段会出现在按钮组里。 */
  let next: number
  if (event.key === 'Home') next = 0
  else if (event.key === 'End') next = buttons.length - 1
  else if (event.key === 'ArrowLeft') next = (index + buttons.length - 1) % buttons.length
  else if (event.key === 'ArrowRight') next = (index + 1) % buttons.length
  else return
  event.preventDefault()
  source.value = sources.value[next]
  buttons[next].focus()
}
</script>

<template>
  <section class="conflict-preview" aria-label="冲突详情">
    <div class="conflict-info">
      <div class="conflict-kind">
        <strong class="mono">{{ detail.code }}</strong>
        <b>{{ descriptions[detail.code] }}</b>
        <span class="tag">只读</span>
      </div>
      <p v-for="rename in detail.renames" :key="JSON.stringify([rename.stage, rename.from, rename.to])" class="conflict-rename">
        {{ labels[rename.stage] }}改名
        <span class="mono">{{ rename.from }}</span> → <span class="mono">{{ rename.to }}</span>
      </p>
      <p v-if="detail.renameNote" class="conflict-note">{{ detail.renameNote }}</p>
      <p>第 2、3 阶段（ours / theirs）不固定对应本地和远端。合并时分别是当前 HEAD 和并入的一侧，变基时分别是新基线（含已重放的提交）和正在重放的提交。</p>
    </div>
    <div class="conflict-toolbar">
      <div class="seg" role="group" aria-label="冲突预览版本" title="左右方向键切换版本，Esc 返回文件列表" @keydown="navigate">
        <button v-for="item in sources" :key="item" type="button" :class="{ active: source === item }"
          :aria-pressed="source === item" :data-source="item" @click="source = item">{{ labels[item] }}</button>
      </div>
      <span v-if="stage" class="mono conflict-object" :title="'文件模式 ' + stage.mode + ' · 对象 ' + stage.oid">
        {{ stage.mode }} · {{ stage.oid.slice(0, 10) }}
      </span>
      <span v-else-if="preview.kind === 'patch' && preview.content.includes('@@@ ')" class="conflict-object">前两列分别对照第 2、3 阶段</span>
    </div>
    <GitDiffPreview :key="source" :diff="preview" />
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
</style>
