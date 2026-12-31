<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { Check, ChevronDown, ChevronRight, CloudDownload, Ellipsis, Pencil, Plus, Search, Star, Tag, Trash2, X } from '@lucide/vue'
import type { TagTarget } from '@/lib/gitTags'
import type { StashTarget } from '@/lib/gitStash'
import { treeLabel, type WorktreeTarget } from '@/lib/gitWorktrees'
import { projectPathLabel } from '@/lib/projects'
import { previewGit } from '@/lib/git'
import { branchNameError } from '@/composables/useGitBranches'
import type { ManageBranchRequest } from '@/lib/gitBranches'
import { fullRef, handleResourceKey, resourceClicks, useGitResourceTree, type Branch, type ResourceProps } from './useGitResourceTree'

/** 父级控制工作台尺寸、浏览范围和窄窗关闭后的焦点。 */
const props = defineProps<ResourceProps>()
const emit = defineEmits<{
  browse: [fullRef: string]; close: []
  /** 完整引用和对象号一起送入只读比较，不从短名重新猜测。 */
  compare: [reference: string, oid: string]
  /** 只发送本次确认时冻结的本地目标。 */
  manage: [request: ManageBranchRequest]
  /** 只发起确认或预览，实际写入与联网入口由当前工作台统一控制。 */
  tag: [target: TagTarget]
  stash: [target: StashTarget]
  worktree: [target: WorktreeTarget]
  configure: [remote?: string]
  fetch: [remote: string]
}>()
/** 本地确认与顶栏共用状态机，输入框只编辑本次确认。 */
const { local, search, keyword, prefs, sections, toggle, selected, tracking, dismiss, activate,
  tagsOpen, tagRows, tagError, retryTags, configsOpen, configRows,
  stashOpen, stashRows, stashError, retryStash,
  treesOpen, treeRows, treeError, retryTrees,
  create, reading, remoteError, readRemote, refresh, failure } = useGitResourceTree(props)
const { choice, newName, invalidName, canConfirm, blockedReason, summary, headLabel, isCurrent, loading, error } = local
/** 菜单与确认页覆盖列表，返回时保留原滚动位置。 */
const panel = computed(() => !!selected.value || !!choice.value)
const source = computed(() => selected.value && 'tracking' in selected.value ? selected.value : undefined)
const input = ref<HTMLInputElement>()
const cancel = ref<HTMLButtonElement>()
const nameInput = ref<HTMLInputElement>()
const list = ref<HTMLElement>()
/** 整理操作独立于检出确认，清空名称不能切换到删除模式。 */
const action = ref<'rename' | 'delete'>()
const renameTo = ref('')
const renameInput = ref<HTMLInputElement>()
/** 和后端一样，整理分支必须从干净的其他本地分支发起。 */
const dirty = computed(() => props.repo.changes.length > 0)
const renameError = computed(() => action.value === 'rename' ? branchNameError(renameTo.value, local.filtered.value) : '')
/** 刷新和切换项目会撤销菜单，原来的操作类型与名称也须同步失效。 */
watch(selected, () => { action.value = undefined; renameTo.value = '' }, { flush: 'sync' })

/** 改名预选原名供编辑，删除默认聚焦返回，禁止按键重复进入确认。 */
async function prepare(kind: 'rename' | 'delete') {
  if (!selected.value || source.value || props.busy) return
  action.value = kind
  renameTo.value = selected.value.name
  await nextTick()
  if (kind === 'rename') renameInput.value?.select()
  else cancel.value?.focus()
}

/** 离开菜单后才打开对话框，窄窗让出空间并保留原历史页面。 */
function compare() {
  const item = selected.value
  if (!item || props.busy) return
  dismiss()
  if (props.overlay) emit('close')
  emit('compare', fullRef(item), item.oid)
}

/** 同步消费确认，拒绝不可见、占用、当前删除以及已失效的本地目标。 */
function confirmManagement() {
  const item = selected.value
  const kind = action.value
  if (!kind || !item || !('worktreePath' in item) || !local.filtered.value.includes(item)
    || props.busy || blockedReason.value || renameError.value || previewGit
    || dirty.value || props.repo.headState !== 'branch' || isCurrent(item) || item.worktreePath) return
  const target = { name: item.name, oid: item.oid, expected: props.repo.writeToken }
  const request: ManageBranchRequest = kind === 'rename'
    ? { ...target, action: kind, newName: renameTo.value }
    : { ...target, action: kind, newName: null }
  dismiss()
  if (props.overlay) emit('close')
  emit('manage', request)
}

/** 进入覆盖面板时由父级调用。 */
function focusSearch() {
  dismiss()
  void nextTick(() => input.value?.focus())
}
defineExpose({ focusSearch })

/** 键盘、菜单与回到当前直接浏览，鼠标双击只打开一次确认。 */
const { browse, clearPending } = resourceClicks(key => {
  dismiss()
  emit('browse', key)
  if (props.overlay) emit('close')
})

/** 两种菜单入口共享同一分支快照。 */
function open(item: Branch, confirm = false) {
  clearPending()
  if (confirm) activate(item)
  else selected.value = item
}

/** 输入法组合期间保留候选操作，菜单优先消费 Esc，其余交给外层。 */
function keyboard(event: KeyboardEvent) {
  clearPending()
  // 确认页被移除后浏览器可能把焦点移到 body。显式恢复搜索焦点，确保下一次 Esc
  // 仍在侧栏内部冒泡，由覆盖面板处理并归还焦点到外层触发器。
  if (handleResourceKey(event, panel.value, focusSearch)) return
  if (panel.value || !['ArrowDown', 'ArrowUp'].includes(event.key)) return
  const buttons = Array.from(list.value?.querySelectorAll<HTMLButtonElement>('button[data-row]:enabled') ?? [])
  const current = buttons.indexOf(event.target as HTMLButtonElement)
  const down = event.key === 'ArrowDown'
  const index = current < 0 ? (down ? 0 : buttons.length - 1) : current + (down ? 1 : -1)
  event.preventDefault()
  ;(buttons[index] ?? input.value)?.focus()
}

watch([() => props.projectId, () => props.repo, () => props.repo.writeToken, () => props.repo.root,
  () => props.revision, () => props.busy, () => props.overlay, search], clearPending)
watch([choice, selected], () => {
  if (choice.value === 'create') nameInput.value?.focus()
  else if (panel.value) cancel.value?.focus()
  else if (!props.busy && document.activeElement === document.body) input.value?.focus()
}, { flush: 'post' })
onBeforeUnmount(clearPending)
</script>

<template>
  <section class="resources" aria-label="Git 资源" @keydown="keyboard" @pointerdown="clearPending">
    <div v-show="!panel" class="explorer">
      <label class="search-box">
        <Search class="ic ic-xs" />
        <input ref="input" v-model="search" placeholder="搜索 Git 资源" aria-label="搜索分支" aria-description="同时搜索标签、搁置、工作树与远端" spellcheck="false" />
        <button v-if="search" type="button" aria-label="清空搜索" @click="search = ''; focusSearch()"><X class="ic ic-xs" /></button>
      </label>
      <button v-if="browsing" class="btn xs ghost" type="button" @click="browse('')">回到当前分支</button>
      <div ref="list" class="scroll">
        <p v-if="failure" role="alert">{{ failure }}</p>
        <p v-if="blockedReason" role="status">{{ blockedReason }}</p>
        <p v-if="error" role="alert">{{ error }} <button class="btn xs" type="button" @click="refresh">重试</button></p>
        <p v-if="remoteError" role="alert">{{ remoteError }} <button class="btn xs" type="button" @click="readRemote">重试</button></p>
        <div v-for="group in sections" :key="group.key" role="group" :aria-label="group.label">
          <div class="heading">
            <button type="button" data-row :aria-expanded="group.open" :aria-disabled="!!keyword"
              @click="!keyword && toggle(group.key, group.open)">
              <component :is="group.open ? ChevronDown : ChevronRight" class="ic ic-xs" />
              {{ group.label }} <small>{{ group.items?.length }}</small>
            </button>
            <button v-if="group.key === 'local'" type="button" aria-label="新建本地分支" title="从当前提交新建本地分支"
              :disabled="busy || loading || !!error || !!blockedReason" @click="create()"><Plus class="ic ic-sm" /></button>
          </div>
          <template v-if="group.open">
            <p v-if="group.key === 'local' ? loading : group.key === 'remote' && reading">正在读取…</p>
            <p v-if="group.items?.length === 0">{{ keyword ? '没有匹配的分支' : '暂无分支' }}</p>
            <div v-for="row in group.rows" :key="row.key" class="entry"
              :class="{ active: row.item && browsing === row.key }"
              :style="{ paddingLeft: Math.min(row.depth + 1, 5) * 12 + 'px' }">
              <button v-if="!row.item" type="button" data-row :aria-expanded="row.open" :aria-disabled="!!keyword"
                :title="row.label" @click="!keyword && toggle(row.key, row.open)">
                <component :is="row.open ? ChevronDown : ChevronRight" class="ic ic-xs" /><bdi>{{ row.label }}</bdi>
              </button>
              <template v-else>
                <button type="button" data-row :aria-label="row.key" :aria-pressed="browsing === row.key"
                  :title="[row.key, row.item.oid, 'worktreePath' in row.item && row.item.worktreePath].filter(Boolean).join('\n')"
                  @click="browse(row.key, $event)" @dblclick="open(row.item, true)" @contextmenu.prevent="open(row.item)"
                  @keydown.shift.f10.prevent="open(row.item)" @keydown.context-menu.prevent="open(row.item)">
                  <Check v-if="'worktreePath' in row.item && isCurrent(row.item)" class="ic ic-xs current" />
                  <bdi class="mono">{{ row.label }}</bdi>
                  <small v-if="'worktreePath' in row.item && isCurrent(row.item)" class="current">当前</small>
                  <small v-else-if="'worktreePath' in row.item && row.item.worktreePath">占用</small>
                  <small v-if="browsing === row.key">浏览</small>
                </button>
                <button type="button" :aria-label="'操作 ' + row.key" title="分支操作" @click="open(row.item)">
                  <Star v-if="prefs.stars.has(row.key)" class="ic ic-xs current" fill="currentColor" />
                  <Ellipsis v-else class="ic ic-xs" />
                </button>
              </template>
            </div>
          </template>
        </div>
        <div role="group" aria-label="标签">
          <div class="heading">
            <button type="button" data-row :aria-expanded="tagsOpen" :aria-disabled="!!keyword" @click="!keyword && toggle('tags', tagsOpen)">
              <component :is="tagsOpen ? ChevronDown : ChevronRight" class="ic ic-xs" />标签 <small>{{ tagRows?.length }}</small>
            </button>
            <button type="button" aria-label="新建本地标签" title="从当前提交创建轻量标签"
              :disabled="busy || previewGit || !!repo.mergeState || repo.headState === 'unborn'" @click="emit('tag', { action: 'create' })">
              <Plus class="ic ic-sm" />
            </button>
          </div>
          <template v-if="tagsOpen">
            <p v-if="tagError" role="alert">{{ tagError }} <button class="btn xs" @click="retryTags++">重试</button></p>
            <p v-else-if="!tagRows">正在读取…</p>
            <p v-else-if="!tagRows.length">{{ keyword ? '没有匹配的标签' : '暂无本地标签' }}</p>
            <div v-for="item in tagRows" :key="item.name" class="entry extra" :class="{ active: browsing === 'refs/tags/' + item.name }">
              <button type="button" data-row :aria-label="'refs/tags/' + item.name" :disabled="!item.commit || busy"
                :aria-pressed="browsing === 'refs/tags/' + item.name" :title="item.name + '\n' + (item.commit ?? item.oid)"
                @click="browse('refs/tags/' + item.name)">
                <Tag class="ic ic-xs" /><bdi class="mono">{{ item.name }}</bdi>
                <small v-if="!item.commit">非提交</small><small v-else-if="item.annotated">附注</small>
              </button>
              <button type="button" :aria-label="'删除本地标签 ' + item.name" title="删除本地标签…"
                :disabled="busy || previewGit || !!repo.mergeState" @click="emit('tag', { action: 'delete', tag: item })">
                <Trash2 class="ic ic-xs" />
              </button>
            </div>
          </template>
        </div>
        <div role="group" aria-label="搁置">
          <div class="heading">
            <button type="button" data-row :aria-expanded="stashOpen" :aria-disabled="!!keyword" @click="!keyword && toggle('stash', stashOpen)">
              <component :is="stashOpen ? ChevronDown : ChevronRight" class="ic ic-xs" />搁置 <small>{{ stashRows?.length }}</small>
            </button>
            <button type="button" aria-label="搁置改动" :title="repo.changes.length ? '选择要搁置的文件…' : '当前没有改动'"
              :disabled="busy || previewGit || !!repo.mergeState || repo.headState === 'unborn' || !repo.changes.length"
              @click="emit('stash', { kind: 'save' })"><Plus class="ic ic-sm" /></button>
          </div>
          <template v-if="stashOpen">
            <p v-if="stashError" role="alert">{{ stashError }} <button class="btn xs" @click="retryStash++">重试</button></p>
            <p v-else-if="!stashRows">正在读取…</p>
            <p v-else-if="!stashRows.length">{{ keyword ? '没有匹配的搁置' : '暂无搁置记录' }}</p>
            <div v-for="item in stashRows" :key="item.index" class="entry extra">
              <button type="button" data-row :disabled="busy" :aria-label="'查看搁置 ' + item.index"
                :title="[item.subject, item.date, item.oid].join('\n')" @click="emit('stash', { kind: 'view', entry: item })">
                <small class="mono">@{{ '{' + item.index + '}' }}</small><bdi>{{ item.subject || item.oid.slice(0, 10) }}</bdi>
              </button>
            </div>
          </template>
        </div>
        <div v-if="!previewGit" role="group" aria-label="工作树">
          <div class="heading">
            <button type="button" data-row :aria-expanded="treesOpen" :aria-disabled="!!keyword"
              @click="!keyword && toggle('worktrees', treesOpen)">
              <component :is="treesOpen ? ChevronDown : ChevronRight" class="ic ic-xs" />工作树 <small>{{ treeRows?.length }}</small>
            </button>
            <button type="button" aria-label="新建工作树" title="在新目录检出本地分支…"
              :disabled="busy || !!repo.mergeState || repo.headState === 'unborn'"
              @click="emit('worktree', { kind: 'add' })"><Plus class="ic ic-sm" /></button>
          </div>
          <template v-if="treesOpen">
            <p v-if="treeError" role="alert">{{ treeError }} <button class="btn xs" @click="retryTrees++">重试</button></p>
            <p v-else-if="!treeRows">正在读取…</p>
            <p v-else-if="!treeRows.length">{{ keyword ? '没有匹配的工作树' : '没有可显示的工作树' }}</p>
            <div v-for="(item, index) in treeRows" :key="item.token + ':' + index" class="entry extra">
              <button type="button" data-row :disabled="busy" :aria-label="'查看工作树 ' + item.path"
                :title="[item.path, item.branch, item.reason].filter(Boolean).join('\n')" @click="emit('worktree', { kind: 'view', entry: item })">
                <bdi class="tree-name">{{ treeLabel(item) }}<small><span dir="ltr">{{ projectPathLabel(item.path) }}</span></small></bdi>
                <small v-if="item.current" class="current">当前</small>
                <small v-else-if="item.main">主树</small>
                <small v-if="item.prunable || !item.available">不可用</small>
                <small v-else-if="item.locked">已锁</small>
              </button>
            </div>
          </template>
        </div>
        <div role="group" aria-label="远端管理">
          <div class="heading">
            <button type="button" data-row :aria-expanded="configsOpen" :aria-disabled="!!keyword" @click="!keyword && toggle('configs', configsOpen)">
              <component :is="configsOpen ? ChevronDown : ChevronRight" class="ic ic-xs" />远端管理
              <small v-if="!remoteLoading && !remoteFailure">{{ configRows.length }}</small>
            </button>
            <button type="button" aria-label="添加远端" title="添加远端…" :disabled="busy || remoteLoading || !!remoteFailure" @click="emit('configure')">
              <Plus class="ic ic-sm" />
            </button>
          </div>
          <template v-if="configsOpen">
            <p v-if="remoteLoading || busy">正在读取…</p>
            <p v-else-if="remoteFailure" role="alert">读取远端失败，请刷新仓库。</p>
            <p v-else-if="!configRows.length">{{ keyword ? '没有匹配的远端' : '尚未添加远端' }}</p>
            <div v-for="name in configRows" v-else :key="name" class="entry extra">
              <button type="button" data-row :aria-label="'编辑远端 ' + name" :title="name + ' · 编辑地址…'"
                :disabled="previewGit" @click="emit('configure', name)">
                <bdi class="mono">{{ name }}</bdi><Pencil class="ic ic-xs" />
              </button>
              <button type="button" :aria-label="'获取远端 ' + name" title="预览获取范围…" @click="emit('fetch', name)">
                <CloudDownload class="ic ic-xs" />
              </button>
            </div>
          </template>
        </div>
      </div>
    </div>
    <div v-if="panel" class="scroll actions" role="group" aria-label="分支操作">
      <button ref="cancel" class="btn xs" type="button" @click="dismiss">返回列表</button>
      <strong v-if="selected"><bdi>{{ fullRef(selected) }}</bdi></strong>
      <p>当前 <bdi>{{ headLabel }}</bdi> · {{ summary }}</p>
      <p v-if="blockedReason || error || loading">{{ blockedReason || error || '正在核对本地分支…' }}</p>
      <template v-if="selected && action">
        <strong>{{ action === 'rename' ? '重命名本地分支' : '删除本地分支' }}</strong>
        <bdi class="mono">{{ repo.root }}</bdi>
        <bdi class="mono">{{ selected.oid }}</bdi>
        <template v-if="action === 'rename'">
          <label for="branch-rename">新分支名称</label>
          <input id="branch-rename" ref="renameInput" v-model="renameTo" class="f-input mono" spellcheck="false" />
          <p v-if="renameError" role="status">{{ renameError }}</p>
          <p>仅修改本地名称，远端分支名称保持不变。</p>
        </template>
        <p v-else>仅删除已合入当前分支并通过 Git 安全检查的本地分支。对应的本地分支日志也会移除，远端不变。</p>
        <button type="button" class="btn xs" :class="action === 'delete' ? 'danger' : 'primary'"
          :disabled="busy || dirty || !!renameError || !!blockedReason || previewGit" @click="confirmManagement">
          {{ action === 'rename' ? '确认改名' : '确认删除本地分支' }}
        </button>
      </template>
      <template v-else-if="selected && !choice">
        <button class="btn xs" type="button" @click="browse(fullRef(selected))">查看历史</button>
        <button v-if="repo.headState === 'branch' && (source || ('worktreePath' in selected && !isCurrent(selected)))"
          class="btn xs" type="button" :disabled="busy || previewGit" @click="compare">比较与合并</button>
        <button class="btn xs" type="button" @click="toggle(fullRef(selected)); dismiss()">
          {{ prefs.stars.has(fullRef(selected)) ? '取消收藏' : '收藏分支' }}
        </button>
        <template v-if="!blockedReason && !error && !loading && !busy">
          <template v-if="source">
            <p>{{ tracking.length ? '已跟踪此远程分支' : '暂无本地分支跟踪此引用' }}</p>
            <div v-for="{ branch, target } in tracking" :key="branch.name">
              <p v-if="!target">{{ branch.name }} 状态已变化，请刷新仓库</p>
              <p v-else-if="isCurrent(target)">{{ branch.name }} 已检出</p>
              <p v-else-if="target.worktreePath">{{ branch.name }} 被占用 · {{ target.worktreePath }}</p>
              <button v-else class="btn xs" type="button" @click="local.choose(target)">切换到 {{ branch.name }}</button>
            </div>
            <button class="btn xs" type="button" @click="create(source)">新建本地跟踪分支</button>
          </template>
          <template v-else-if="'worktreePath' in selected">
            <p v-if="isCurrent(selected)">已检出当前分支</p>
            <p v-else-if="selected.worktreePath">其他工作树占用 · {{ selected.worktreePath }}</p>
            <button v-else class="btn xs" type="button" @click="local.choose(selected)">切换分支</button>
            <template v-if="repo.headState === 'branch' && !isCurrent(selected) && !selected.worktreePath">
              <p v-if="dirty">整理分支前请先处理工作区和暂存区改动。</p>
              <button class="btn xs" type="button" :disabled="dirty || previewGit" @click="prepare('rename')">重命名…</button>
              <button class="btn xs danger" type="button" :disabled="dirty || previewGit" @click="prepare('delete')">安全删除…</button>
            </template>
          </template>
        </template>
      </template>
      <template v-if="choice">
        <p>操作范围为整个工作树</p><bdi class="mono">{{ repo.root }}</bdi>
        <p v-if="source">{{ choice === 'create' ? '起点和上游' : '核对上游' }} · {{ fullRef(source) }} · {{ source.oid }}</p>
        <template v-if="choice === 'create'">
          <p v-if="!source">从当前提交创建并切换</p>
          <input ref="nameInput" v-model="newName" class="f-input mono" aria-label="新分支名称" placeholder="新分支名称" spellcheck="false" />
          <p v-if="invalidName" role="status">{{ invalidName }}</p>
        </template>
        <p v-else>切换到 <bdi>{{ choice.name }}</bdi> · {{ choice.oid }}</p>
        <p v-if="repo.headState === 'detached'">如需保留分离 HEAD 上的提交，请先从当前提交新建分支。</p>
        <p v-if="repo.changes.length && source">从远程分支切换或新建前，请先处理暂存区、工作区和未跟踪文件的改动。</p>
        <p v-else-if="repo.changes.length">将尝试保留本地改动。若切换会覆盖改动，Git 将拒绝操作。</p>
        <p v-if="previewGit">演示模式下无法写入仓库。</p>
        <button type="button" class="btn xs primary" :disabled="!canConfirm || (!!source && !!repo.changes.length)" @click="local.confirm">
          {{ choice === 'create' ? '新建并切换' : '确认切换' }}
        </button>
      </template>
    </div>
  </section>
</template>

<style scoped>
/* 由父级决定尺寸。列表与确认页分别滚动，路径再长也不撑开左栏。 */
.resources, .explorer { height: 100%; min-width: 0; min-height: 0; display: flex; flex-direction: column; }
.resources { color: var(--ink); font-size: 12px; overflow-wrap: anywhere; }
.search-box { margin: 8px; flex: none; width: auto; }
.scroll { min-height: 0; overflow: auto; overscroll-behavior: contain; padding: 0 6px 8px; }
.heading, .entry, [data-row] { display: flex; align-items: center; min-width: 0; }
.heading { margin-top: 4px; border-top: 1px solid var(--line); font-weight: 600; }
.entry, .heading button { border-radius: var(--r-ctl); }
.extra { padding-left: 12px; }
.extra button:disabled { opacity: .65; cursor: default; }
.heading button, .entry button { padding: 5px; min-height: 27px; }
[data-row] { flex: 1; gap: 5px; text-align: left; }
[data-row] bdi { flex: 1; overflow: hidden; white-space: nowrap; text-overflow: ellipsis; }
/* 长路径保留末级目录名，文字本身仍按从左到右的顺序排列。 */
.tree-name small { display: block; overflow: hidden; text-overflow: ellipsis; direction: rtl; text-align: left; }
small, .ic { flex: none; }
small, p { color: var(--ink-2); }
p { margin: 5px; }
.entry:hover, .heading button:hover, .entry button + button:hover { background: var(--hover-s); }
.entry.active { background: var(--sel-bg); font-weight: 600; }
.current { color: var(--ok); }
.actions { display: grid; gap: 8px; grid-template-columns: minmax(0, 1fr); padding: 10px; }
.actions .btn { white-space: normal; height: auto; max-width: 100%; }
.actions input { min-width: 0; }
.actions bdi { user-select: text; }
[role="alert"] { color: var(--danger-ink); }
</style>
