<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { useVirtualList } from '@vueuse/core'
import { GitCommitHorizontal } from '@lucide/vue'
import CommitGraphRow from './CommitGraphRow.vue'
import GitDiffPreview from './GitDiffPreview.vue'
import { useGitHistory } from '@/composables/useGitHistory'
import { appearance } from '@/composables/useAppearance'
import { commitGraphWidth } from '@/lib/commitGraph'

/** 历史查询按已保存的项目标识定位本地仓库。 */
const props = defineProps<{ projectId: string; initialResource?: string; allowTag?: boolean }>()
/** 将历史下拉框和外部引用刷新后的真实范围同步给同一标签的资源树。 */
const emit = defineEmits<{ scope: [name: string]; tag: [commit: string] }>()
const {
  snapshot, scope, remotes, labels, rows, lanes, hasMore, loading, listError,
  selected, parent, detail, detailLoading, detailError, file, diff, diffLoading, diffError,
  open, synchronize, filter, more, selectCommit, selectFile, dispose,
} = useGitHistory()

/** 行高与原型的 --hist-h 一致；切换密度时按原来的首条可见记录重算虚拟滚动位置。 */
const rowHeight = computed(() => appearance.density === 'dense' ? 26 : 31)
const { list, containerProps, wrapperProps, scrollTo } = useVirtualList(rows, { itemHeight: () => rowHeight.value, overscan: 8 })
watch(rowHeight, (_, old) => {
  const offset = containerProps.ref.value?.scrollTop ?? 0
  void nextTick(() => scrollTo(Math.floor(offset / old)))
})
/** 文件过多时逐批渲染；一次提交的文件清单已由后端限定大小。 */
const fileBatch = 80
const fileLimit = ref(fileBatch)
/** 两类分支共用已读取的引用快照；标签只在图上展示。 */
const localBranches = computed(() => snapshot.value?.refs.filter(item => item.kind === 'local') ?? [])
const remoteBranches = computed(() => snapshot.value?.refs.filter(item => item.kind === 'remote') ?? [])
/** 摘要区已展示提交标题，正文仅隐藏已完全相同的第一行。 */
const body = computed(() => {
  const message = detail.value?.message.trimEnd() || ''
  const [first, ...rest] = message.split('\n')
  return first === selected.value?.subject ? rest.join('\n').trimStart() : message
})
/** Git 列表中的文件状态，以文字解释单字符标识。 */
const changeNames: Record<string, string> = { A: '新增', M: '修改', D: '删除', R: '重命名', C: '复制', T: '类型变更' }
/** 显示本地日期与分钟，原始带时区时间同时保存在 title 和 datetime 中。 */
const dateFormat = new Intl.DateTimeFormat('zh-CN', { year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit', hour12: false })

/** 遇到无法解析的时间直接展示 Git 原值，不影响其他提交渲染。 */
function displayDate(iso: string) {
  const value = new Date(iso)
  return Number.isNaN(value.getTime()) ? iso : dateFormat.format(value)
}

/** 手动刷新当前引用、列表与图形，之后的分页从新快照继续。 */
function reload() {
  scrollTo(0)
  return open(props.projectId)
}

/** 键盘方向键移动到相邻提交，跨过虚拟边界时先滚动再聚焦。 */
async function moveRow(event: KeyboardEvent, index: number) {
  const target = event.key === 'ArrowUp' ? index - 1 : index + 1
  const row = rows.value[target]
  if (!row) return
  event.preventDefault()
  const container = containerProps.ref.value
  if (!container) return
  const top = target * rowHeight.value
  if (top < container.scrollTop || top + rowHeight.value > container.scrollTop + container.clientHeight) scrollTo(target)
  await nextTick()
  container.querySelector<HTMLButtonElement>(`[data-oid="${row.commit.oid}"]`)?.focus({ preventScroll: true })
  void selectCommit(row.commit)
}

/** 切换分支或远端开关时从新的第一行开始，不沿用上一个列表的滚动偏移。 */
function applyFilter(next: string, showRemotes: boolean) {
  scrollTo(0)
  void filter(next, showRemotes)
}

/** 资源树每次选择均重验引用，不使用上次历史页缓存的分支起点。 */
function browse(resource: string) {
  return open(props.projectId, resource)
}
watch(scope, name => emit('scope', name), { flush: 'sync' })
watch(() => props.projectId, () => { void open(props.projectId, props.initialResource) }, { immediate: true })
// 只有重新建立提交图才回到第一行，单纯同步引用不打断翻页和阅读位置。
watch(rows, (next, previous) => {
  if (!next.length && previous.length) scrollTo(0)
})
watch(detail, () => { fileLimit.value = fileBatch })
onUnmounted(dispose)
defineExpose({ reload, synchronize, browse, busy: loading })
</script>

<template>
  <section class="hist-split" aria-label="提交历史">
    <section class="hist-list" aria-label="提交列表">
      <div class="hist-filt">
        <label>历史范围
          <select :value="scope" :disabled="!snapshot" aria-label="历史范围" @change="applyFilter(($event.target as HTMLSelectElement).value, remotes)">
            <option value="current">当前检出（HEAD）</option>
            <option value="all">全部分支</option>
            <option v-if="scope.startsWith('refs/tags/')" :value="scope">标签 · {{ scope.slice(10) }}</option>
            <optgroup v-if="localBranches.length" label="本地分支"><option v-for="item in localBranches" :key="item.name" :value="item.name">{{ item.label }}</option></optgroup>
            <optgroup v-if="remotes && remoteBranches.length" label="远端跟踪分支"><option v-for="item in remoteBranches" :key="item.name" :value="item.name">{{ item.label }}</option></optgroup>
          </select>
        </label>
        <label><input type="checkbox" :checked="remotes" :disabled="!snapshot" @change="applyFilter(scope, ($event.target as HTMLInputElement).checked)" />显示远端跟踪分支</label>
        <span class="tag outline" title="分支筛选只读取本地引用，不会切换分支或访问远端">离线读取</span>
      </div>
        <div v-if="!rows.length" class="waiting" :role="listError ? 'alert' : 'status'">
          <p>{{ listError || (loading ? '正在读取提交历史…' : '当前范围内没有提交。') }}</p>
          <button v-if="listError" type="button" class="text-button" @click="reload">重新读取</button>
        </div>
        <div v-show="rows.length" v-bind="containerProps" class="hist-scroll" :style="{ '--graph-width': commitGraphWidth(lanes) + 'px' }">
          <div v-bind="wrapperProps">
            <button v-for="{ data: row, index } in list" :key="row.commit.oid" type="button" class="g-row"
              :class="{ active: selected?.oid === row.commit.oid }"
              :data-oid="row.commit.oid" :aria-pressed="selected?.oid === row.commit.oid"
              @click="selectCommit(row.commit)" @keydown.up="moveRow($event, index)" @keydown.down="moveRow($event, index)">
              <CommitGraphRow :row="row.graph" :lane-count="lanes" />
              <span class="g-subj-line">
                <span v-if="snapshot?.head === row.commit.oid" class="ref head">HEAD</span>
                <span v-for="label in labels.get(row.commit.oid)?.slice(0, 2)" :key="label.name" :class="['ref', label.kind]" :title="label.name">{{ label.label }}</span>
                <span class="g-subj" :title="row.commit.subject">{{ row.commit.subject || '（无提交说明）' }}</span>
              </span>
              <span class="g-meta" :title="row.commit.author + ' · ' + displayDate(row.commit.date)">{{ row.commit.author }} · {{ displayDate(row.commit.date).slice(5, 10) }}</span>
              <code class="g-oid" :title="row.commit.oid">{{ row.commit.oid.slice(0, 8) }}</code>
            </button>
          </div>
        </div>
        <div v-if="hasMore" class="pager">
          <span v-if="listError" role="alert">{{ listError }}</span>
          <button type="button" class="text-button" :disabled="loading" @click="more">{{ loading ? '正在读取…' : listError ? '重试加载更多提交' : '加载更多提交' }}</button>
        </div>
      </section>

      <section class="history-detail" aria-label="提交详情">
        <div v-if="!selected" class="waiting"><GitCommitHorizontal :size="24" aria-hidden="true" /><p>选择一条提交，查看说明和文件改动。</p></div>
        <template v-else>
          <div class="commit-summary">
            <button v-if="allowTag" type="button" class="btn xs history-create-tag" @click="emit('tag', selected.oid)">创建标签…</button>
            <h3>{{ selected.subject || '（无提交说明）' }}</h3>
            <p class="detail-meta">{{ selected.author }} · <time :datetime="selected.date" :title="selected.date">{{ displayDate(selected.date) }}</time> · <code :title="selected.oid">{{ selected.oid.slice(0, 8) }}</code></p>
            <div v-if="labels.get(selected.oid)?.length" class="summary-labels">
              <span v-for="label in labels.get(selected.oid)" :key="label.name" :class="['ref', label.kind]" :title="label.name">{{ label.label }}</span>
            </div>
            <pre v-if="body">{{ body }}</pre>
            <label v-if="selected.parents.length > 1" class="parent-field">比较父提交
              <select aria-label="比较父提交" :value="parent" @change="selectCommit(selected, ($event.target as HTMLSelectElement).value)">
                <option v-for="(oid, index) in selected.parents" :key="oid" :value="oid">父提交 {{ index + 1 }} · {{ oid.slice(0, 8) }}</option>
              </select>
            </label>
            <p v-else-if="selected.parents.length" class="base-info">父提交 <code :title="selected.parents[0]">{{ selected.parents[0].slice(0, 8) }}</code></p>
            <p v-else-if="detail && !detail.parents.length" class="base-info">初始提交 · 与空树比较</p>
          </div>
          <div v-if="detailLoading || detailError" class="waiting" :role="detailError ? 'alert' : 'status'">
            <p>{{ detailError || '正在读取提交详情…' }}</p>
            <button v-if="detailError" type="button" class="text-button" @click="selectCommit(selected, parent)">重新读取</button>
          </div>
          <template v-else-if="detail">
            <div v-if="!detail.files.length" class="waiting"><p>相对当前比较基准没有文件改动。</p></div>
            <template v-else>
              <div class="commit-files" aria-label="提交的变更文件">
                <h4>变更文件 <span>{{ detail.files.length }}</span></h4>
                <button v-for="change in detail.files.slice(0, fileLimit)" :key="change.path" type="button" class="history-file"
                  :title="change.originalPath ? change.originalPath + ' → ' + change.path : change.path"
                  :aria-pressed="file?.path === change.path" @click="selectFile(change)">
                  <span :class="['st-chip', change.status]" :aria-label="changeNames[change.status] || change.status">{{ change.status }}</span>
                  <span class="file-name">{{ change.originalPath ? change.originalPath + ' → ' : '' }}{{ change.path }}</span>
                </button>
                <button v-if="detail.files.length > fileLimit" type="button" class="text-button" @click="fileLimit += fileBatch">显示更多文件</button>
              </div>
              <p v-if="!file" class="waiting">选择文件，查看本次提交的差异。</p>
              <template v-else>
                <div class="patch-name">{{ file.path }}</div>
                <div v-if="diffLoading || diffError" class="waiting" :role="diffError ? 'alert' : 'status'">
                  <p>{{ diffError || '正在读取文件差异…' }}</p>
                  <button v-if="diffError" type="button" class="text-button" @click="selectFile(file)">重新读取</button>
                </div>
                <GitDiffPreview v-else-if="diff" :diff="diff" />
              </template>
            </template>
          </template>
        </template>
      </section>
  </section>
</template>

<style scoped>
.history-create-tag { float: right; margin-left: 8px; }
.hist-filt { flex-wrap: wrap; justify-content: flex-start; }
.hist-filt .tag { margin-left: auto; }
.hist-filt label, .parent-field { display: inline-flex; align-items: center; gap: 6px; font-size: 11.5px; }
.hist-filt select, .parent-field select { min-width: 100px; max-width: 180px; padding: 3px 6px; background: var(--soft); border-radius: var(--r-ctl); }
.hist-scroll { padding-block: 0; }
.g-row { grid-template-columns: var(--graph-width) minmax(0, 1fr) 100px 58px; min-width: calc(var(--graph-width) + 380px); }
.g-row :deep(.commit-graph-row) { width: var(--graph-width); }
.g-row:focus-visible, .history-file:focus-visible { outline-offset: -2px; }
.g-row .ref { max-width: 24%; }
.ref, .g-oid, .st-chip, .patch-name { font-family: 'Cascadia Code', Consolas, monospace; }
.ref, .file-name { display: block; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
.summary-labels { display: flex; flex-wrap: wrap; gap: 4px; margin-block: 5px; }
.summary-labels .ref { max-width: 100%; }
.detail-meta, .base-info, .commit-files h4 span { color: var(--ink-2); font-size: 11px; }
.pager { padding: 3px 10px; text-align: center; border-top: 1px solid var(--line); }
.pager span { display: block; font-size: 12px; }
.text-button { padding: 6px; border-radius: var(--r-ctl); color: var(--ink); font-size: 12px; }
.waiting { display: flex; flex: 1; min-height: 0; flex-direction: column; justify-content: center; align-items: center; gap: 8px; margin: 0; padding: 12px; text-align: center; overflow: auto; overflow-wrap: anywhere; color: var(--ink-2); font-size: 11.8px; }
.waiting p { margin: 0; }
.history-detail { display: flex; flex-direction: column; min-height: 0; min-width: 0; }
.commit-summary { flex: 0 1 auto; max-height: 40%; overflow: auto; padding: 10px 12px; border-bottom: 1px solid var(--line); }
.commit-summary h3 { margin: 0; font-size: 13.5px; font-weight: 600; overflow-wrap: anywhere; }
.commit-summary pre { white-space: pre-wrap; overflow-wrap: anywhere; margin: 6px 0; font: inherit; font-size: 12px; }
.detail-meta, .base-info { margin: 3px 0; overflow-wrap: anywhere; }
.parent-field { margin-top: 6px; }
.commit-files { flex: 0 1 auto; max-height: 34%; overflow: auto; padding: 4px 6px 7px; border-bottom: 1px solid var(--line); }
.commit-files h4 { margin: 0; font-size: 11px; padding: 5px; color: var(--ink-2); }
.history-file { width: 100%; border-radius: var(--r-chip); padding: 4px 6px; display: flex; align-items: center; gap: 6px; text-align: left; font-size: 11.8px; }
.history-file:hover, .text-button:hover { background: var(--hover); }
.history-file[aria-pressed='true'] { background: var(--sel-bg); }
.patch-name { padding: 5px 12px; background: var(--island-alt); font-size: 11.8px; overflow-wrap: anywhere; max-height: 3.8em; overflow: auto; }
@container (max-width: 690px) {
  .hist-split { grid-template-columns: minmax(0, 1fr); grid-template-rows: 43% minmax(0, 1fr); }
  .hist-list { border-right: 0; border-bottom: 1px solid var(--line); }
}
</style>
