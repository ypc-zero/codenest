<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { Check, Code, Copy, FolderDown, FolderOpen, GitBranch, LayoutGrid, List, MoreHorizontal, PanelRight, Pencil, Plus, Search, Star, Terminal, Trash2, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { act, addProject, clone, copyPath, data, defaultTool, launch, launching, pending, projectDraft, repairProject as repair, saveProjectField } from '@/composables/useWorkspace'
import { ask } from '@/composables/useDialog'
import { appearance } from '@/composables/useAppearance'
import { filterProjects, projectMark, projectName, projectPathLabel, projectRange } from '@/lib/projects'
import type { Project } from '@/lib/types'
import ProjectMenu from './ProjectMenu.vue'
import ProjectViewport from './ProjectViewport.vue'

/** 父层管理分组、命令面板与仓库标签。切到 Git 时通过 v-show 保留筛选和滚动位置。 */
const props = defineProps<{ view: string }>()
/** 添加已有目录与克隆新目录分别交给父组件，克隆操作不依赖当前项目。 */
const emit = defineEmits<{
  showAll: []; openGit: [projectId: string]; openPalette: []; openAdd: []
  /** 从工具栏或空状态请求新建克隆弹窗。 */ openClone: []
}>()
/** 视图和检索条件按不同用途分开，调整排序时保留选集。 */
const query = ref(''), source = ref(''), status = ref('all'), sort = ref('recent')
const cards = ref(false), drawer = ref(false)
const searchInput = ref<HTMLInputElement>()
const viewport = ref<InstanceType<typeof ProjectViewport>>()
/** 列表高度与 --row-h 对齐；卡片高度包含行间距，以便进行虚拟滚动。 */
const rowHeight = computed(() => cards.value
  ? (appearance.density === 'dense' ? 106 : 114)
  : (appearance.density === 'dense' ? 31 : 40))
/** 空白组名仅用于显示，所有选择仍使用稳定标识。 */
const groupNames = computed(() => new Map(data.value.groups.map(g => [g.id, g.name])))
const title = computed(() => props.view === 'all' ? '全部项目' : props.view === 'favorites' ? '收藏' : groupNames.value.get(props.view) || '未分组')
const filters = computed(() => ({ view: props.view, query: query.value, source: source.value, status: status.value, sort: sort.value }))
const filtered = computed(() => filterProjects(data.value.projects, filters.value))
/** 单行焦点与多选独立；勾选、移动分组及切换布局不会误用旧行号。 */
const activeId = ref(''), anchor = ref('')
const active = computed(() => filtered.value.find(p => p.id === activeId.value) ?? filtered.value[0])
const selectedIds = ref(new Set<string>())
const selected = computed(() => selectedIds.value.size ? filtered.value.filter(p => selectedIds.value.has(p.id)).map(p => p.id) : [])
const allSelected = computed(() => !!filtered.value.length && selected.value.length === filtered.value.length)
/** 行内编辑支持别名与说明，完整编辑使用独立草稿。 */
type InlineField = 'alias' | 'description'
const inline = ref<{ id: string; field: InlineField; value: string } | null>(null)
const editing = ref<Project | null>(null)
const toolPicker = ref<Project | null>(null)
const enabledTools = computed(() => data.value.tools.filter(t => t.enabled))
/** 默认编辑器和终端以外的首个常用工具，在列表中保留一键启动入口。 */
function extraTool(project: Project) {
  const editor = defaultTool(project, 'editor'), terminal = defaultTool(project, 'terminal')
  return enabledTools.value.find(tool => tool.favorite && tool.id !== editor?.id && tool.id !== terminal?.id)
}
/** 菜单与详情都从最新快照中取值。 */
const menu = ref<{ x: number; y: number; id: string } | null>(null)
const menuProject = computed(() => menu.value && filtered.value.find(p => p.id === menu.value?.id))
const sourceNames = computed(() => {
  const p = active.value
  if (!p) return ''
  const names = data.value.sources.filter(s => p.sourceIds.includes(s.id)).map(s => s.name)
  if (p.manual) names.unshift('手动添加')
  return names.join('、') || '无来源'
})

/** 仅在不再显示的项目上清除焦点。当前结果之外的记录不能继续参与批量操作。 */
watch(filtered, items => {
  if (!items.some(p => p.id === activeId.value)) activeId.value = items[0]?.id ?? ''
  if (selected.value.length !== selectedIds.value.size) selectedIds.value = new Set(selected.value)
  if (!items.some(p => p.id === anchor.value)) anchor.value = ''
  if (!menuProject.value) menu.value = null
}, { immediate: true })
watch([() => props.view, query, source, status], () => {
  clearSelection()
  menu.value = null
  viewport.value?.reveal(0, true)
})
watch(() => data.value.sources, sources => {
  if (source.value && !sources.some(item => item.id === source.value)) source.value = ''
})
watch(query, text => {
  if (text === '>') {
    query.value = ''
    emit('openPalette')
  }
})
// 列高、宽度变化时优先保留正在查看的项目。
watch([rowHeight, sort], async () => {
  await nextTick()
  const index = filtered.value.findIndex(p => p.id === activeId.value)
  if (index >= 0) viewport.value?.reveal(index)
})

/** 重置列表条件，保留当前排序偏好。 */
function resetFilters() {
  query.value = ''
  source.value = ''
  status.value = 'all'
}
/** 保留快捷搜索入口，支持父层命令和定位。 */
function focusSearch() { searchInput.value?.focus() }
/** 添加单目录后定位到后台返回的新增或已有项目。 */
async function addAndLocate() {
  const id = await addProject()
  if (id) await focusProject(id)
}
/** 仅在目标被当前条件隐藏时放宽筛选，随后让虚拟列表先挂载目标行。 */
async function focusProject(id: string) {
  const record = data.value.projects.find(p => p.id === id)
  if (!record) return
  if (!filterProjects([record], { ...filters.value, view: 'all' }).length) resetFilters()
  if (!filterProjects([record], { ...filters.value, query: '', source: '', status: 'all' }).length) emit('showAll')
  await nextTick()
  await focusIndex(filtered.value.findIndex(p => p.id === id))
}
/** 移动键盘焦点，不重新滚动已可见的项目。 */
async function focusIndex(index: number) {
  const project = filtered.value[index]
  if (!project) return
  activeId.value = project.id
  viewport.value?.reveal(index)
  await nextTick()
  document.getElementById('row-' + project.id)?.focus({ preventScroll: true })
}
/** 列表和卡片的键盘操作，避免接管行内按钮和输入框。 */
function rowKey(event: KeyboardEvent, project: Project) {
  if (event.target !== event.currentTarget || event.isComposing) return
  const step = viewport.value?.columns || 1
  const offsets: Record<string, number> = { ArrowUp: -step, ArrowDown: step, ArrowLeft: -1, ArrowRight: 1 }
  if (event.key === 'Enter') openDefault(project, event.altKey ? 'terminal' : 'editor')
  else if (event.key === ' ') selectProject(project, event.shiftKey)
  else if (event.key === 'F2') void beginEdit(project, 'alias')
  else if (event.key in offsets) {
    const index = filtered.value.findIndex(p => p.id === project.id)
    void focusIndex(Math.max(0, Math.min(filtered.value.length - 1, index + offsets[event.key])))
  } else return
  event.preventDefault()
  event.stopPropagation()
}
/** 全局快捷键由父组件确认当前处于项目总览后派发。 */
function handleShortcut(event: KeyboardEvent) {
  if (editing.value || toolPicker.value || event.isComposing || event.defaultPrevented) return
  const input = event.target instanceof Element && event.target.closest('input,textarea,select,[contenteditable=true]')
  if (event.key === 'Escape') {
    if (menu.value) menu.value = null
    else if (query.value) query.value = ''
    else if (selectedIds.value.size) clearSelection()
    else drawer.value = false
  } else if (input || menu.value) return
  else if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'a') toggleAll(true)
  else if (event.altKey && event.key === 'Enter' && active.value) openDefault(active.value, 'terminal')
  else return
  event.preventDefault()
}
defineExpose({ focusSearch, addAndLocate, focusProject, handleShortcut })

/** 取消选择时一并释放区间锚点，避免之后 Shift 选到意料之外的项目。 */
function clearSelection() { selectedIds.value.clear(); anchor.value = '' }
/** 一般点击只聚焦，带修饰键点击等同于勾选。 */
function pick(event: MouseEvent, project: Project) {
  if (event.shiftKey || event.ctrlKey || event.metaKey) selectProject(project, event.shiftKey)
  else activeId.value = anchor.value = project.id
}
/** Shift 连选基于同一可见顺序，支持反向选取与跨虚拟窗口的长区间。 */
function selectProject(project: Project, range: boolean) {
  activeId.value = project.id
  if (range && anchor.value) {
    for (const id of projectRange(filtered.value, anchor.value, project.id)) selectedIds.value.add(id)
  } else {
    anchor.value = project.id
    if (!selectedIds.value.delete(project.id)) selectedIds.value.add(project.id)
  }
}
/** 按钮切换全选，Ctrl+A 只选中，不切换。 */
function toggleAll(force = false) {
  if (!force && allSelected.value) clearSelection()
  else selectedIds.value = new Set(filtered.value.map(p => p.id))
}
/** 单个与批量修改共用同一个后端动作，避免提交完整项目覆盖异步变化。 */
async function batch(ids: string[], groupId: string | null, favorite: boolean | null = null) {
  if (!ids.length) return
  await act({ type: 'batch_projects', ids, change_group: favorite === null, group_id: groupId, favorite },
    favorite === null ? '分组已更新' : favorite ? '已收藏' : '已取消收藏')
}
/** 保持分组选择器为无默认选项的菜单，允许连续设置相同分组。 */
function moveSelection(event: Event) {
  const input = event.target as HTMLSelectElement
  void batch(selected.value, input.value || null)
  input.selectedIndex = 0
}
/** 移除前确认，等待期间如果列表刷新，只提交仍在筛选范围内的已确认项目。 */
async function removeProjects(ids: string[]) {
  if (!await ask({ title: '移除 ' + ids.length + ' 个项目？', description: '仅移除管理记录，不删除磁盘文件。来源项目将加入忽略列表，可在设置中恢复。', confirm: '移除记录', danger: true })) return
  const confirmed = new Set(ids)
  const visible = filtered.value.filter(p => confirmed.has(p.id)).map(p => p.id)
  if (visible.length && await act({ type: 'remove_projects', ids: visible }, '项目记录已移除')) clearSelection()
}
/** 先查项目覆盖的默认工具，未配置或停用时交给选择器。 */
function openDefault(project: Project, kind: 'editor' | 'terminal' = 'editor') {
  if (!project.available) return
  const tool = defaultTool(project, kind)
  if (tool) void launch(project, tool)
  else toolPicker.value = project
}
/** 键盘触发更多操作时以按钮边界为定位点。 */
function contextMenu(event: MouseEvent, project: Project) {
  const box = (event.currentTarget as HTMLElement).getBoundingClientRect()
  activeId.value = project.id
  menu.value = { id: project.id, x: event.clientX || box.left, y: event.clientY || box.bottom }
}
/** 所有表单入口等候失焦保存完成后再复制资料，失败时保留先前的编辑草稿。 */
async function editDetails(project: Project) {
  const latest = await projectDraft(project.id)
  if (!editing.value && latest) editing.value = latest
}
/** 焦点交给行内编辑框，跨行内容统一在完整表单中处理。 */
async function beginEdit(project: Project, field: InlineField) {
  activeId.value = project.id
  // 多行说明直接在完整表单编辑，避免单行 input 将换行折叠。
  if (field === 'description' && /[\r\n]/.test(project.description)) {
    await editDetails(project)
    return
  }
  inline.value = { id: project.id, field, value: project[field] }
  await nextTick()
  document.getElementById('project-inline')?.focus()
}
/** 中文输入法在候选阶段自行处理回车和退出，避免提前卸载输入框。 */
function inlineKey(event: KeyboardEvent, project: Project) {
  if (event.isComposing || event.keyCode === 229) return
  if (event.key === 'Enter') saveInline(project)
  else if (event.key === 'Escape') inline.value = null
  else return
  event.preventDefault()
}
/** 回车和失焦共用保存逻辑，先清理草稿防止重复提交。 */
function saveInline(project: Project) {
  const draft = inline.value
  if (draft?.id !== project.id) return
  inline.value = null
  void saveField(project, draft.field, draft.value)
}
/** 详情和列表写入字段时使用同一约束，失败在完整表单中恢复草稿。 */
async function saveField(project: Project, field: InlineField, value: string) {
  const text = field === 'alias' ? value.trim() : value
  if (project[field] === text) return
  if (await saveProjectField(project.id, field, text)) return
  const latest = await projectDraft(project.id)
  if (latest) editing.value = { ...latest, [field]: text }
}
/** 修改说明、分组和默认工具，失败保留草稿。 */
async function saveDetails() {
  if (!editing.value || pending.value) return
  const project = clone(editing.value)
  project.alias = project.alias.trim()
  if (await act({ type: 'save_project', project })) editing.value = null
}
/** 关闭有改动的资料表单前确认，Escape 不会直接丢失输入。 */
async function closeDetails(open: boolean) {
  if (open || !editing.value) return
  const original = data.value.projects.find(p => p.id === editing.value?.id)
  if (JSON.stringify(original) === JSON.stringify(editing.value) || await ask({ title: '放弃未保存的修改？', description: '项目资料尚未保存。', confirm: '放弃修改' })) editing.value = null
}
/** 以紧凑日期展示近期使用时间，精确时间通过悬停可查。 */
function opened(ms: number) {
  if (!ms) return '从未打开'
  const date = new Date(ms)
  return date.toDateString() === new Date().toDateString()
    ? date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
    : date.toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' })
}
</script>

<template>
  <div class="project-workspace" :class="{ inspecting: drawer && active }">
    <section class="island projects" aria-label="项目列表">
      <div class="toolbar">
        <div class="toolbar-l">
          <h1 :title="title">{{ title }}</h1>
          <span class="cnt tab-num">{{ filtered.length }} / {{ data.projects.length }}</span>
        </div>
        <div class="toolbar-r">
          <div class="search-box">
            <Search class="ic ic-sm" />
            <input ref="searchInput" v-model="query" type="search" aria-label="搜索项目" placeholder="多词筛选 · Ctrl+K 命令面板"
              @keydown.down.prevent="focusIndex(0)" />
          </div>
          <select v-model="source" class="mini-select" aria-label="来源筛选">
            <option value="">全部来源</option>
            <option v-for="s in data.sources" :key="s.id" :value="s.id">{{ s.name }}</option>
          </select>
          <select v-model="status" class="mini-select" aria-label="状态筛选">
            <option value="all">全部状态</option><option value="available">目录可用</option><option value="missing">路径失效</option>
          </select>
          <select v-model="sort" class="mini-select sort" aria-label="项目排序">
            <option value="recent">最近打开</option><option value="oldest">最早打开</option>
            <option value="name">名称升序</option><option value="name-desc">名称降序</option>
          </select>
          <div class="seg" role="group" aria-label="布局">
            <button :class="{ active: !cards }" :aria-pressed="!cards" title="列表" aria-label="列表" @click="cards = false"><List class="ic ic-xs" /></button>
            <button :class="{ active: cards }" :aria-pressed="cards" title="卡片" aria-label="卡片" @click="cards = true"><LayoutGrid class="ic ic-xs" /></button>
          </div>
          <button class="btn xs icon" :class="{ ghost: !drawer }" title="右侧详情抽屉" aria-label="右侧详情抽屉"
            :aria-pressed="drawer" :disabled="!active" @click="drawer = !drawer"><PanelRight class="ic ic-sm" /></button>
          <button class="btn xs" aria-label="克隆仓库" title="克隆仓库" @click="emit('openClone')"><FolderDown class="ic ic-xs" />克隆</button>
          <button class="btn primary xs" aria-label="添加项目" @click="emit('openAdd')"><Plus class="ic ic-xs" />添加</button>
        </div>
      </div>
      <div v-if="!cards && filtered.length" class="list-head">
        <button class="chk" :class="{ on: allSelected }" role="checkbox" :aria-checked="allSelected ? true : selected.length ? 'mixed' : false"
          aria-label="全选筛选结果" @click="toggleAll()"><Check class="ic" /></button>
        <span />
        <span>项目与路径</span>
        <span class="desc-cell">说明</span>
        <span class="group-cell">分组</span>
        <span class="time-cell">最近打开</span>
        <span class="op-title">操作</span>
      </div>
      <div v-if="!data.projects.length" class="empty-state">
        <FolderOpen class="ic" /><h3>还没有项目</h3>
        <p>添加已有目录、克隆仓库，或在设置中批量加载项目。</p>
        <div class="actions">
          <button class="btn" aria-label="克隆仓库" @click="emit('openClone')">克隆仓库</button>
          <button class="btn primary" @click="emit('openAdd')">添加项目</button>
        </div>
      </div>
      <div v-else-if="!filtered.length" class="empty-state">
        <Search class="ic" /><h3>没有找到匹配的项目</h3><p>试试更短的关键词，或查看全部项目。</p>
        <button class="btn" @click="resetFilters(); emit('showAll')">重置筛选</button>
      </div>
      <!-- 两种布局复用同一行内容与快捷键，只改变排列与虚拟行高。 -->
      <ProjectViewport v-else :key="rowHeight" ref="viewport" v-slot="{ project }"
        :projects="filtered" :cards="cards" :row-height="rowHeight">
        <div :id="'row-' + project.id" class="record" tabindex="0"
          :class="[cards ? 'tile' : 'row', { active: active?.id === project.id, missing: !project.available }]"
          @click="pick($event, project)" @dblclick="openDefault(project)" @keydown="rowKey($event, project)"
          @contextmenu.prevent="contextMenu($event, project)">
          <button class="chk" :class="{ on: selectedIds.has(project.id) }" role="checkbox"
            :aria-label="'选择 ' + projectName(project)" :aria-checked="selectedIds.has(project.id)"
            @click.stop="selectProject(project, $event.shiftKey)" @dblclick.stop><Check class="ic" /></button>
          <span class="badge" :class="{ 'is-off': !project.available }" aria-hidden="true">{{ projectMark(project) }}</span>
          <div class="name-cell">
            <div class="name-line">
              <input v-if="inline?.field === 'alias' && inline.id === project.id" id="project-inline" v-model="inline.value"
                class="inline-input" aria-label="编辑项目名称" :placeholder="project.name" maxlength="80" @click.stop @dblclick.stop
                @keydown.stop="inlineKey($event, project)" @blur="saveInline(project)" />
              <template v-else>
                <strong :title="projectName(project)">{{ projectName(project) }}</strong>
                <button class="rename" :aria-label="'编辑名称 ' + projectName(project)" title="编辑名称 · F2"
                  @click.stop="beginEdit(project, 'alias')" @dblclick.stop><Pencil class="ic ic-xs" /></button>
              </template>
              <span v-if="!project.available" class="tag warn">失效</span>
            </div>
            <div v-if="inline?.id !== project.id || inline.field !== 'alias'" class="path-line mono" :title="project.path">
              <bdi>{{ projectPathLabel(project.path) }}</bdi>
            </div>
          </div>
          <div class="desc-cell">
            <input v-if="inline?.field === 'description' && inline.id === project.id" id="project-inline" v-model="inline.value"
              class="inline-input" aria-label="编辑说明" maxlength="500" @click.stop @dblclick.stop
              @keydown.stop="inlineKey($event, project)" @blur="saveInline(project)" />
            <button v-else class="inline-edit" :title="project.description || '点击添加说明'" @dblclick.stop
              @click.stop="beginEdit(project, 'description')">{{ project.description || '添加说明' }}</button>
          </div>
          <div class="group-cell">
            <button class="tag" @click.stop="editDetails(project)" @dblclick.stop>
              <span>{{ groupNames.get(project.groupId || '') || '未分组' }}</span>
            </button>
          </div>
          <span class="time-cell" :title="project.lastOpened ? new Date(project.lastOpened).toLocaleString() : ''">{{ opened(project.lastOpened) }}</span>
          <div class="act-cell" :class="{ extended: !cards && extraTool(project) }" @click.stop @dblclick.stop>
            <button class="star-btn" :class="{ fav: project.favorite }" :aria-label="(project.favorite ? '取消收藏 ' : '收藏 ') + projectName(project)"
              @click="batch([project.id], null, !project.favorite)"><Star class="ic ic-sm" /></button>
            <button :id="'git-' + project.id" class="btn ghost xs icon" title="Git 工作台"
              :aria-label="'查看 ' + projectName(project) + ' 的 Git 改动'" @click="emit('openGit', project.id)"><GitBranch class="ic ic-sm" /></button>
            <button v-if="project.available" class="btn xs ed" :disabled="launching === project.id"
              :title="defaultTool(project, 'editor')?.name || '选择编辑器'" @click="openDefault(project)">
              <span>{{ defaultTool(project, 'editor')?.name || '打开' }}</span>
            </button>
            <button v-else class="btn warn xs ed" @click="repair(project)">修正路径</button>
            <button class="btn ghost xs icon term-only" aria-label="在终端中打开" title="在终端中打开"
              :disabled="!project.available || launching === project.id" @click="openDefault(project, 'terminal')"><Terminal class="ic ic-sm" /></button>
            <button v-if="!cards && extraTool(project)" class="btn ghost xs icon extra-tool" :title="extraTool(project)!.name"
              :aria-label="'使用 ' + extraTool(project)!.name + ' 打开'" :disabled="!project.available || launching === project.id"
              @click="launch(project, extraTool(project)!)"><Code class="ic ic-sm" /></button>
            <button class="btn ghost xs icon" :aria-label="projectName(project) + ' 更多操作'" title="更多操作"
              @click="contextMenu($event, project)"><MoreHorizontal class="ic ic-sm" /></button>
          </div>
        </div>
      </ProjectViewport>
      <div class="foot-bar">
        <span>共 {{ data.projects.length }} 个项目 · 双击或 Enter 打开 · Alt+Enter 终端</span>
        <span>F2 修改名称 · 点击说明编辑 · Shift 连选</span>
      </div>
    </section>

    <aside v-if="drawer && active" :key="active.id" class="island drawer" aria-label="项目详情">
      <div class="drawer-top">
        <div class="badge lg" :class="{ 'is-off': !active.available }">{{ projectMark(active) }}</div>
        <div class="info"><h2>{{ projectName(active) }}</h2><p class="mono">{{ active.path }}</p></div>
        <button class="btn ghost xs icon" aria-label="收起详情" @click="drawer = false"><X class="ic ic-sm" /></button>
      </div>
      <div class="drawer-grid">
        <button v-if="active.available" class="btn primary xs" @click="openDefault(active)">
          <Code class="ic ic-sm" /><span>{{ defaultTool(active, 'editor')?.name || '打开' }}</span>
        </button>
        <button v-else class="btn warn xs" @click="repair(active)">修正路径</button>
        <button class="btn xs" :disabled="!active.available" @click="openDefault(active, 'terminal')"><Terminal class="ic ic-sm" />终端</button>
        <button class="btn xs" @click="emit('openGit', active.id)"><GitBranch class="ic ic-sm" />Git 工作台</button>
        <button class="btn xs" @click="copyPath(active.path)"><Copy class="ic ic-sm" />复制路径</button>
      </div>
      <div class="d-sec">
        <span class="d-lbl">别名与说明</span>
        <input class="f-input" :value="active.alias" :placeholder="active.name" maxlength="80" aria-label="项目别名"
          @change="saveField(active, 'alias', ($event.target as HTMLInputElement).value)" />
        <textarea class="f-textarea" :value="active.description" placeholder="补充项目备注…" maxlength="500" aria-label="项目说明"
          @change="saveField(active, 'description', ($event.target as HTMLTextAreaElement).value)" />
      </div>
      <div class="d-sec">
        <span class="d-lbl">元数据</span>
        <div class="d-kv"><span>分组</span><span>{{ groupNames.get(active.groupId || '') || '未分组' }}</span></div>
        <div class="d-kv"><span>来源</span><span>{{ sourceNames }}</span></div>
        <div class="d-kv"><span>最近打开</span><span>{{ active.lastOpened ? new Date(active.lastOpened).toLocaleString() : '从未打开' }}</span></div>
      </div>
      <button class="btn xs" @click="editDetails(active)">编辑资料与默认工具</button>
      <button class="btn danger xs remove" @click="removeProjects([active.id])"><Trash2 class="ic ic-xs" />移除管理记录</button>
    </aside>

    <ProjectMenu v-if="menu && menuProject" :key="menuProject.id" :project="menuProject" :x="menu.x" :y="menu.y"
      @close="menu = null" @edit="editDetails(menuProject!)" @git="emit('openGit', menuProject!.id)"
      @repair="repair(menuProject!)" @move="batch([menuProject!.id], $event)" @remove="removeProjects([menuProject!.id])" />

    <div v-if="selected.length" class="sel-bar">
      <span>已选 {{ selected.length }} 项</span>
      <select class="btn xs" aria-label="批量移动到分组" @change="moveSelection">
        <option disabled selected>移动到分组</option><option value="">未分组</option>
        <option v-for="g in data.groups" :key="g.id" :value="g.id">{{ g.name }}</option>
      </select>
      <button class="btn xs" @click="batch(selected, null, true)">收藏</button>
      <button class="btn xs" @click="batch(selected, null, false)">取消收藏</button>
      <button class="btn xs" @click="removeProjects(selected)">移除</button>
      <small>仅移除管理记录，不删磁盘文件</small>
      <button class="btn xs icon" aria-label="取消选择" @click="clearSelection"><X class="ic ic-xs" /></button>
    </div>

    <Dialog :open="Boolean(editing)" @update:open="closeDetails">
      <DialogContent class="sm:max-w-xl">
        <DialogHeader><DialogTitle>编辑项目资料</DialogTitle><DialogDescription>{{ editing?.name }} · 修改资料不会改变磁盘目录。</DialogDescription></DialogHeader>
        <form v-if="editing" class="form-grid" @submit.prevent="saveDetails">
          <label class="field full">项目名称
            <input v-model="editing.alias" maxlength="80" :placeholder="editing.name" />
            <small>留空使用目录名「{{ editing.name }}」，不会重命名磁盘目录。</small>
          </label>
          <label class="field full">说明
            <textarea v-model="editing.description" rows="4" maxlength="500" placeholder="项目用途、备注或使用说明" @keydown.ctrl.enter.prevent="saveDetails" />
            <small>{{ editing.description.length }}/500 · Ctrl+Enter 保存</small>
          </label>
          <label class="field">分组
            <select v-model="editing.groupId">
              <option :value="null">未分组</option><option v-for="g in data.groups" :key="g.id" :value="g.id">{{ g.name }}</option>
            </select>
          </label>
          <label class="field">默认编辑器
            <select v-model="editing.editorId">
              <option :value="null">继承全局设置</option>
              <option v-for="t in data.tools.filter(t => t.kind === 'editor')" :key="t.id" :value="t.id">{{ t.name }}{{ t.enabled ? '' : '（停用）' }}</option>
            </select>
          </label>
          <label class="field full">默认终端
            <select v-model="editing.terminalId">
              <option :value="null">继承全局设置</option>
              <option v-for="t in data.tools.filter(t => t.kind === 'terminal')" :key="t.id" :value="t.id">{{ t.name }}{{ t.enabled ? '' : '（停用）' }}</option>
            </select>
          </label>
          <div class="form-footer full">
            <button type="button" class="btn" @click="closeDetails(false)">取消</button>
            <button type="submit" class="btn primary" :disabled="pending > 0">保存资料</button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
    <Dialog :open="Boolean(toolPicker)" @update:open="!$event && (toolPicker = null)">
      <DialogContent>
        <DialogHeader><DialogTitle>选择打开方式</DialogTitle><DialogDescription>尚未设置可用的默认工具。可在设置或项目资料中指定。</DialogDescription></DialogHeader>
        <button v-for="tool in enabledTools" :key="tool.id" class="btn" @click="launch(toolPicker!, tool); toolPicker = null">{{ tool.name }}</button>
        <p v-if="!enabledTools.length">请先在“设置 → 打开方式”中配置程序。</p>
      </DialogContent>
    </Dialog>
  </div>
</template>

<style scoped>
/* 详情独立成岛。空间不足时在列表上展开，窄窗口仍可编辑项目元数据。 */
.project-workspace { min-width: 0; min-height: 0; display: flex; gap: var(--shell-gap); }
.projects { flex: 1; min-width: 0; container-type: inline-size; }
.drawer { flex: 0 0 288px; display: flex; overflow: auto; }
.drawer > * { flex-shrink: 0; }
.info { min-width: 0; flex: 1; overflow-wrap: anywhere; }
.d-kv { gap: 10px; align-items: flex-start; }
.d-kv > :first-child { flex: none; }
.d-kv > :last-child { text-align: right; overflow-wrap: anywhere; }
.remove { margin-top: auto; }
.toolbar-l h1 { max-width: 200px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.mini-select { max-width: 112px; }
.mini-select.sort { background: transparent; }
.search-box input { padding: 0; background: transparent; border: 0; outline: none; }
.op-title { text-align: right; padding-right: 5px; }
.sel-bar { white-space: nowrap; z-index: 40; max-width: 95vw; flex-wrap: wrap; }
.sel-bar select { max-width: 130px; }
.sel-bar option { background: var(--island); color: var(--ink); }
/* 额外保留“更多”按钮，让触控和纯键盘用户都能发现右键菜单。 */
.projects { --project-cols: 16px 24px minmax(0, 1.35fr) minmax(0, 1.3fr) 72px 74px 180px; }
.list-head, .record.row { grid-template-columns: var(--project-cols); }
.record { outline-offset: -2px; min-width: 0; user-select: none; }
.record.row { height: var(--row-h); border-bottom: 1px solid var(--row-line); padding-block: 0; }
.record.row.active, .record.row:hover { border-bottom-color: transparent; }
.act-cell { grid-template-columns: 22px 22px minmax(0, 1fr) 22px 22px; gap: 4px; }
.act-cell.extended { grid-template-columns: 22px 22px minmax(0, 1fr) 22px 22px 22px; }
.ed span, .drawer-grid span, .tag span, .inline-edit { max-width: 100%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tag { max-width: 100%; }
.inline-edit { display: block; text-align: left; }
.inline-input { user-select: text; outline: none; }
.path-line { direction: rtl; text-align: left; }
.name-line, .path-line { line-height: 1.28; }
.name-line .tag { flex-shrink: 0; }
.rename { color: var(--ink-2); opacity: 0; }
.record:hover .rename, .record:focus-within .rename { opacity: 1; }
.desc-cell, .group-cell, .drawer-grid > * { min-width: 0; }
.record:focus-within .star-btn { opacity: 1; }
.record.tile {
  display: grid; grid-template-columns: 16px 24px minmax(0, 1fr) auto;
  grid-template-rows: minmax(0, 1fr) 20px 22px; gap: 4px 6px; align-items: center;
}
.tile .name-cell { grid-column: 3 / 5; }
.tile .path-line { display: block; }
.tile .desc-cell { grid-column: 1 / 4; }
.tile .time-cell { grid-row: 2; grid-column: 4; }
.tile .group-cell { grid-row: 3; grid-column: 1 / 3; }
.tile .act-cell { grid-row: 3; grid-column: 3 / 5; }
.tile .group-cell .tag { padding-inline: 3px; }
.tile .act-cell .ed { max-width: 90px; }
@media (max-width: 1060px) {
  /* 浮层只覆盖项目行，给上方的筛选、抽屉开关和目录操作留出完整一行。 */
  .project-workspace { position: relative; container-type: inline-size; }
  .drawer { position: absolute; top: calc(39px + var(--shell-gap)); bottom: 0; right: 0; width: min(288px, 95%); z-index: 25; box-shadow: var(--shadow-lg); }
  .record .act-cell .term-only { display: inline-flex; }
  @container (max-width: 759px) {
    .drawer { top: calc(70px + var(--shell-gap)); }
  }
}
/* 以列表实际宽度决定收起列，展开详情或切换窄轨都不挤压快捷操作。 */
@container (max-width: 790px) {
  .list-head, .record.row { grid-template-columns: 16px 24px minmax(0, 1.35fr) minmax(0, 1fr) 180px; }
  :is(.row, .list-head) :is(.group-cell, .time-cell), .foot-bar span + span { display: none; }
}
/* 优先收缩搜索框和长分组名。1024 宽的双栏仍让筛选、抽屉和两个目录入口保持同一行。 */
@container (min-width: 760px) {
  .toolbar, .toolbar-r { flex-wrap: nowrap; }
  /* 长来源名称会增大筛选器的固有宽度。为标题和计数保留空间，多出的宽度由搜索框让出。 */
  .toolbar-l { min-width: 0; max-width: 20%; }
  .toolbar-l .cnt { white-space: nowrap; }
  .toolbar-r { flex: 1; min-width: 0; justify-content: flex-end; }
  .toolbar-r > :not(.search-box) { flex-shrink: 0; }
  .search-box { flex: 0 1 224px; min-width: min(128px, 14cqi); }
}
@container (max-width: 920px) {
  .toolbar-l h1 { max-width: 94px; }
  .mini-select { max-width: 92px; padding-inline: 4px; }
}
/* 详情占用一列时，首行放标题与搜索，第二行保留全部操作，避免只把添加按钮挤到第三行。 */
@container (min-width: 490px) and (max-width: 759px) {
  .toolbar { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)) repeat(4, auto); gap: 5px; }
  .toolbar-l { grid-column: 1 / 3; min-width: 0; }
  .toolbar-l .cnt { white-space: nowrap; }
  .toolbar-r { display: contents; }
  .search-box { grid-column: 3 / -1; width: auto; }
  .mini-select { max-width: none; }
}
@container (max-width: 489px) {
  .toolbar-r { flex: 1 1 100%; }
  .search-box { flex: 1 0 145px; }
}
@container (max-width: 525px) {
  .list-head, .record.row { grid-template-columns: 16px 24px minmax(0, 1fr) 143px; gap: 5px; }
  :is(.row, .list-head) .desc-cell, .row .act-cell .term-only, .row .act-cell .extra-tool { display: none; }
  .row .act-cell { grid-template-columns: 22px 22px minmax(0, 1fr) 22px; }
}
</style>
