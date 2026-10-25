<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { useVirtualList } from '@vueuse/core'
import { AlertTriangle, ArrowDownUp, Code, Copy, FolderOpen, MoreHorizontal, Plus, Search, Star, Terminal, X } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu'
import { act, addProject, choosePath, clone, copyPath, data, defaultTool, launch, launching, pending } from '@/composables/useWorkspace'
import { ask } from '@/composables/useDialog'
import { filterProjects } from '@/lib/projects'
import type { Project } from '@/lib/types'

/** 当前系统视图或分组标识。 */
const props = defineProps<{ view: string }>()
/** 搜索和筛选状态在组件保持挂载时保留。 */
const query = ref(''), source = ref(''), status = ref('all'), sort = ref('recent')
/** 多选使用稳定标识，不能绑定虚拟列表行号。 */
const selected = ref<string[]>([])
/** 当前别名编辑草稿及取消标记。 */
const aliasEdit = ref<{ id: string; value: string } | null>(null)
/** 项目完整资料编辑草稿，只有保存成功才关闭。 */
const editing = ref<Project | null>(null)
/** 缺少默认项时提供工具选择。 */
const toolPicker = ref<Project | null>(null)
/** 搜索输入引用，供 Ctrl+K 聚焦。 */
const searchInput = ref<HTMLInputElement | null>(null)
/** 计算后列表交给固定行高虚拟滚动，只渲染可见行。 */
const filtered = computed(() => filterProjects(data.value.projects, { view: props.view, query: query.value, source: source.value, status: status.value, sort: sort.value }))
const { list, containerProps, wrapperProps, scrollTo } = useVirtualList(filtered, { itemHeight: 64, overscan: 8 })
/** 全选仅作用于当前筛选结果，切换筛选清除选择。 */
const allSelected = computed(() => filtered.value.length > 0 && filtered.value.every(p => selected.value.includes(p.id)))
const enabledTools = computed(() => data.value.tools.filter(t => t.enabled))

watch([() => props.view, query, source, status], () => { selected.value = []; aliasEdit.value = null; scrollTo(0) })
watch(() => data.value.projects, () => { selected.value = selected.value.filter(id => data.value.projects.some(p => p.id === id)) })

/** 由父布局快捷键聚焦搜索。 */
function focusSearch() { searchInput.value?.focus() }
defineExpose({ focusSearch })

/** 根据标识切换单行选择。 */
function toggleSelection(id: string) { selected.value = selected.value.includes(id) ? selected.value.filter(x => x !== id) : [...selected.value, id] }
/** 切换当前结果的全选状态。 */
function toggleAll() { selected.value = allSelected.value ? [] : filtered.value.map(p => p.id) }
/** 收藏独立提交，不覆盖其他资料。 */
async function toggleFavorite(project: Project) { await act({ type: 'batch_projects', ids: [project.id], change_group: false, group_id: null, favorite: !project.favorite }, project.favorite ? '已取消收藏' : '已收藏') }
/** 打开默认编辑器，未配置时展示工具选择菜单。 */
function openDefault(project: Project, kind: 'editor' | 'terminal' = 'editor') { if (!project.available) return; const tool = defaultTool(project, kind); if (tool) void launch(project, tool); else toolPicker.value = project }
/** 默认编辑器与终端之外，再显示一个用户设为常用的快捷入口。 */
function extraTool(project: Project) { return enabledTools.value.find(t => t.favorite && t.id !== defaultTool(project, 'editor')?.id && t.id !== defaultTool(project, 'terminal')?.id) }
/** 别名编辑时优先聚焦对应输入框。 */
async function editAlias(project: Project) { aliasEdit.value = { id: project.id, value: project.alias }; await nextTick(); document.getElementById(`alias-${project.id}`)?.focus() }
/** Enter 和失焦共用保存逻辑，清空草稿先于异步操作，防止重复提交。 */
async function saveAlias(project: Project) {
  if (!aliasEdit.value || aliasEdit.value.id !== project.id) return
  const draft = clone(aliasEdit.value); aliasEdit.value = null
  if (draft.value !== project.alias && !await act({ type: 'save_project', project: { ...clone(project), alias: draft.value } })) aliasEdit.value = draft
}
/** 修改说明、分组和默认工具，失败保留草稿。 */
async function saveDetails() { if (editing.value && await act({ type: 'save_project', project: clone(editing.value) })) editing.value = null }
/** 关闭有改动的资料表单前确认，Escape 不会直接丢失输入。 */
async function closeDetails(open: boolean) {
  if (open || !editing.value) return
  const original = data.value.projects.find(p => p.id === editing.value?.id)
  if (JSON.stringify(original) === JSON.stringify(editing.value) || await ask({ title: '放弃未保存的修改？', description: '项目资料尚未保存。', confirm: '放弃修改' })) editing.value = null
}
/** 移除只影响管理记录，并明确说明自动扫描的忽略行为。 */
async function removeProjects(ids: string[]) {
  if (await ask({ title: `移除 ${ids.length} 个项目？`, description: '仅移除管理记录，不删除磁盘文件。来源项目将加入忽略列表，可在设置中恢复。', confirm: '移除记录', danger: true })) {
    if (await act({ type: 'remove_projects', ids }, '项目记录已移除')) selected.value = []
  }
}
/** 修正失效路径，不改变项目标识。 */
async function repair(project: Project) { const path = await choosePath(); if (path) await act({ type: 'repair_project', id: project.id, path }, '路径已修正') }
/** 批量修改分组或收藏，不依赖隐藏行的 DOM。 */
async function batch(groupId: string | null, favorite: boolean | null = null) { await act({ type: 'batch_projects', ids: selected.value, change_group: favorite === null, group_id: groupId, favorite }, '已更新选中项目') }
/** 行键盘导航滚动到目标项，并将焦点交给新渲染的行。 */
async function rowKey(event: KeyboardEvent, project: Project) {
  if (event.target !== event.currentTarget) return
  if (event.key === 'Enter') { event.preventDefault(); openDefault(project); return }
  if (!['ArrowDown', 'ArrowUp'].includes(event.key)) return
  event.preventDefault()
  const index = filtered.value.findIndex(p => p.id === project.id)
  const target = Math.max(0, Math.min(filtered.value.length - 1, index + (event.key === 'ArrowDown' ? 1 : -1)))
  scrollTo(target); await nextTick(); document.getElementById(`row-${filtered.value[target].id}`)?.focus()
}
/** 右键打开完整项目操作菜单，复用按钮的可访问菜单行为。 */
function contextMenu(event: MouseEvent, project: Project) { event.preventDefault(); document.getElementById(`menu-${project.id}`)?.click() }
</script>

<template>
  <section class="project-area" aria-label="项目列表">
    <div class="filters">
      <div class="search-box"><Search class="icon" /><input ref="searchInput" v-model="query" aria-label="搜索项目" placeholder="搜索名称、别名、说明或路径" /><kbd>Ctrl K</kbd><button v-if="query" class="icon-button" aria-label="清空搜索" @click="query = ''"><X class="icon" /></button></div>
      <select v-model="source" aria-label="来源筛选"><option value="">全部来源</option><option v-for="s in data.sources" :key="s.id" :value="s.id">{{ s.name }}</option></select>
      <select v-model="status" aria-label="状态筛选"><option value="all">全部状态</option><option value="available">目录可用</option><option value="missing">目录不可用</option></select>
      <div class="sort-control"><ArrowDownUp class="icon" /><select v-model="sort" aria-label="项目排序"><option value="recent">最近打开</option><option value="oldest">最早打开</option><option value="name">名称升序</option><option value="name-desc">名称降序</option></select></div>
    </div>
    <div v-if="selected.length" class="selection-bar"><span>已选择 {{ selected.length }} 项</span><DropdownMenu><DropdownMenuTrigger as-child><Button variant="outline" size="sm">移动到分组</Button></DropdownMenuTrigger><DropdownMenuContent><DropdownMenuItem @select="batch(null)">未分组</DropdownMenuItem><DropdownMenuItem v-for="g in data.groups" :key="g.id" @select="batch(g.id)">{{ g.name }}</DropdownMenuItem></DropdownMenuContent></DropdownMenu><Button variant="ghost" size="sm" @click="batch(null, true)">收藏</Button><Button variant="ghost" size="sm" @click="batch(null, false)">取消收藏</Button><Button variant="ghost" size="sm" @click="removeProjects(selected)">移除</Button><Button variant="ghost" size="sm" class="ml-auto" @click="selected = []">取消选择</Button></div>
    <div class="project-table panel">
      <div class="project-grid table-head" role="row"><input type="checkbox" aria-label="全选筛选结果" :checked="allSelected" @change="toggleAll" /><Star class="icon muted" /><span>项目名称</span><span>别名</span><span>说明</span><span>分组</span><span>快捷打开</span></div>
      <div v-if="!data.projects.length" class="empty"><FolderOpen :size="42" class="mx-auto" /><h2>把项目放在触手可及的地方</h2><p>添加单个项目，或在设置中加载整个项目目录。</p><Button @click="addProject"><Plus class="icon" />添加项目</Button></div>
      <div v-else-if="!filtered.length" class="empty"><Search :size="32" class="mx-auto" /><h2>没有找到匹配的项目</h2><p>尝试其他关键词，或清除筛选条件。</p><Button variant="outline" @click="query = ''; source = ''; status = 'all'">清除筛选</Button></div>
      <div v-else v-bind="containerProps" class="virtual-container" aria-label="可滚动项目列表">
        <div v-bind="wrapperProps">
          <div v-for="{ data: project } in list" :id="`row-${project.id}`" :key="project.id" class="project-grid project-row" :class="{ selected: selected.includes(project.id) }" tabindex="0" @dblclick="openDefault(project)" @keydown="rowKey($event, project)" @contextmenu="contextMenu($event, project)">
            <input type="checkbox" :aria-label="`选择 ${project.name}`" :checked="selected.includes(project.id)" @change="toggleSelection(project.id)" @click.stop @dblclick.stop />
            <button class="icon-button" :class="{ 'is-favorite': project.favorite }" :aria-label="project.favorite ? `取消收藏 ${project.name}` : `收藏 ${project.name}`" @click.stop="toggleFavorite(project)" @dblclick.stop><Star class="icon" :fill="project.favorite ? 'currentColor' : 'none'" /></button>
            <div class="project-name"><strong>{{ project.name }}</strong><span :title="project.path">{{ project.path }}</span></div>
            <div class="editable-cell" @click.stop @dblclick.stop><input v-if="aliasEdit?.id === project.id" :id="`alias-${project.id}`" v-model="aliasEdit.value" :aria-label="`编辑 ${project.name} 别名`" maxlength="80" @keydown.enter.prevent="saveAlias(project)" @keydown.esc.prevent="aliasEdit = null" @blur="saveAlias(project)" /><button v-else :class="{ muted: !project.alias }" :title="project.alias || '点击添加别名'" @click="editAlias(project)">{{ project.alias || '添加别名' }}</button></div>
            <button class="description-cell" :class="{ muted: !project.description }" :title="project.description || '点击添加说明'" @click.stop="editing = clone(project)" @dblclick.stop><template v-if="!project.available"><AlertTriangle class="icon text-amber-600" /><span>目录不可用</span></template><template v-else>{{ project.description || '添加说明' }}</template></button>
            <button class="group-cell" @click.stop="editing = clone(project)" @dblclick.stop>{{ data.groups.find(g => g.id === project.groupId)?.name || '未分组' }}</button>
            <div class="row-actions" @click.stop @dblclick.stop>
              <Button variant="outline" size="sm" :disabled="!project.available || launching === project.id" :title="defaultTool(project, 'editor')?.name || '选择编辑器'" @click="openDefault(project)"><Code class="icon text-blue-500" /><span class="editor-label">{{ defaultTool(project, 'editor')?.name || '打开' }}</span></Button>
              <Button variant="outline" size="sm" :disabled="!project.available || launching === project.id" title="在终端中打开" @click="openDefault(project, 'terminal')"><Terminal class="icon" /><span class="terminal-label">终端</span></Button>
              <Button v-if="extraTool(project)" class="extra-tool" variant="outline" size="icon-sm" :disabled="!project.available || launching === project.id" :title="extraTool(project)!.name" :aria-label="`使用 ${extraTool(project)!.name} 打开 ${project.name}`" @click="launch(project, extraTool(project)!)"><Code class="icon" /></Button>
              <DropdownMenu><DropdownMenuTrigger as-child><Button :id="`menu-${project.id}`" variant="ghost" size="icon-sm" :aria-label="`${project.name} 更多操作`"><MoreHorizontal class="icon" /></Button></DropdownMenuTrigger><DropdownMenuContent align="end" class="w-56"><DropdownMenuLabel>使用工具打开</DropdownMenuLabel><DropdownMenuItem v-for="tool in enabledTools" :key="tool.id" :disabled="!project.available" @select="launch(project, tool)">{{ tool.name }}<Star v-if="tool.favorite" class="ml-auto size-3" /></DropdownMenuItem><DropdownMenuSeparator /><DropdownMenuItem @select="copyPath(project.path)"><Copy class="icon" />复制路径</DropdownMenuItem><DropdownMenuItem @select="editing = clone(project)">编辑资料与默认工具</DropdownMenuItem><DropdownMenuItem @select="repair(project)">修正项目路径</DropdownMenuItem><DropdownMenuSeparator /><DropdownMenuItem class="text-destructive" @select="removeProjects([project.id])">移除管理记录</DropdownMenuItem></DropdownMenuContent></DropdownMenu>
            </div>
          </div>
        </div>
      </div>
    </div>
    <footer class="list-summary">{{ filtered.length === data.projects.length ? `共 ${data.projects.length} 个项目` : `找到 ${filtered.length} 项，共 ${data.projects.length} 个项目` }}<span>双击项目打开 · 点击别名或说明编辑</span></footer>
  </section>
  <Dialog :open="Boolean(editing)" @update:open="closeDetails"><DialogContent class="sm:max-w-xl"><DialogHeader><DialogTitle>编辑项目资料</DialogTitle><DialogDescription>{{ editing?.name }} · 修改资料不会改变磁盘目录。</DialogDescription></DialogHeader><form v-if="editing" class="form-grid" @submit.prevent="saveDetails"><label class="field full">别名<input v-model="editing.alias" maxlength="80" placeholder="为项目添加一个容易记住的名称" /></label><label class="field full">说明<textarea v-model="editing.description" rows="4" maxlength="500" placeholder="项目用途、备注或使用说明" @keydown.ctrl.enter.prevent="saveDetails" /><small>{{ editing.description.length }}/500 · Ctrl+Enter 保存</small></label><label class="field">分组<select v-model="editing.groupId"><option :value="null">未分组</option><option v-for="g in data.groups" :key="g.id" :value="g.id">{{ g.name }}</option></select></label><label class="field">默认编辑器<select v-model="editing.editorId"><option :value="null">继承全局设置</option><option v-for="t in data.tools.filter(t => t.kind === 'editor')" :key="t.id" :value="t.id">{{ t.name }}{{ t.enabled ? '' : '（停用）' }}</option></select></label><label class="field full">默认终端<select v-model="editing.terminalId"><option :value="null">继承全局设置</option><option v-for="t in data.tools.filter(t => t.kind === 'terminal')" :key="t.id" :value="t.id">{{ t.name }}{{ t.enabled ? '' : '（停用）' }}</option></select></label><div class="form-footer full"><Button type="button" variant="outline" @click="closeDetails(false)">取消</Button><Button type="submit" :disabled="pending > 0">保存资料</Button></div></form></DialogContent></Dialog>
  <Dialog :open="Boolean(toolPicker)" @update:open="!$event && (toolPicker = null)"><DialogContent><DialogHeader><DialogTitle>选择打开方式</DialogTitle><DialogDescription>尚未设置可用的默认工具。可在设置或项目资料中指定。</DialogDescription></DialogHeader><div class="grid gap-2"><Button v-for="tool in enabledTools" :key="tool.id" variant="outline" @click="launch(toolPicker!, tool); toolPicker = null">{{ tool.name }}</Button><p v-if="!enabledTools.length" class="muted">请先在“设置 → 打开方式”中配置程序。</p></div></DialogContent></Dialog>
</template>

<style scoped>
.project-area { display:flex; flex-direction:column; min-height:0; flex:1; }
.filters { display:flex; gap:10px; margin-bottom:18px; align-items:center; }
.search-box { display:flex; align-items:center; gap:10px; padding:0 12px; border:1px solid var(--border); border-radius:6px; flex:1; min-width:180px; height:38px; color:var(--muted-foreground); }
.search-box input { flex:1; border:0; padding:0; outline:none; width:100%; }
.search-box kbd { font:11px inherit; padding:3px 5px; background:var(--muted); border-radius:4px; white-space:nowrap; }
.filters select { height:38px; font-size:13px; }
.sort-control { position:relative; }.sort-control>svg { position:absolute; top:11px; left:10px; color:var(--muted-foreground); }.sort-control select { padding-left:33px; }
.selection-bar { display:flex; align-items:center; gap:10px; padding:8px 12px; background:var(--accent); margin-bottom:10px; border-radius:6px; }
.project-table { flex:1; min-height:0; display:flex; flex-direction:column; overflow:hidden; }
.project-grid { display:grid; grid-template-columns:22px 28px minmax(160px,1.45fr) minmax(95px,.8fr) minmax(120px,1.4fr) minmax(75px,.6fr) 205px; gap:12px; align-items:center; padding:0 16px; }
.table-head { height:42px; flex-shrink:0; background:var(--muted); color:var(--muted-foreground); font-size:12px; border-bottom:1px solid var(--border); }
.virtual-container { flex:1; min-height:0; overflow:auto; }
.project-row { height:64px; border-bottom:1px solid var(--border); font-size:13px; }.project-row:hover { background:color-mix(in srgb,var(--muted) 70%,transparent); }.project-row.selected { background:var(--accent); }.project-row:focus-visible { outline-offset:-2px; }
.project-name { display:flex; flex-direction:column; gap:4px; min-width:0; }.project-name strong { font-size:14px; font-weight:600; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }.project-name span { font-size:12px; color:var(--muted-foreground); overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }
.is-favorite { color:#d99b17; }.editable-cell { min-width:0; }.editable-cell input { width:100%; padding:5px; }.editable-cell button,.description-cell,.group-cell { display:block; text-align:left; width:100%; background:none; border:0; padding:5px 0; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }.description-cell { display:flex; align-items:center; gap:6px; }.editable-cell button:hover,.description-cell:hover,.group-cell:hover { color:var(--primary); }
.row-actions { display:flex; align-items:center; justify-content:flex-end; gap:5px; }.row-actions button { font-size:12px; }
.list-summary { display:flex; justify-content:space-between; padding:14px 0 0; color:var(--muted-foreground); font-size:12px; }
@media(max-width:1200px) { .project-grid { gap:8px; padding:0 10px; grid-template-columns:18px 24px minmax(130px,1.2fr) minmax(75px,.7fr) minmax(90px,1fr) 65px 125px; }.editor-label,.terminal-label { display:none; }.filters { gap:6px; }.filters select { max-width:110px; }.search-box kbd { display:none; } }
</style>
