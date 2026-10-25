<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { ArrowDown, ArrowLeft, ArrowUp, CheckCircle2, CircleHelp, Folder, FolderOpen, LayoutGrid, LoaderCircle, MoreHorizontal, Plus, RefreshCw, Settings, SlidersHorizontal, SquareTerminal, Star, X } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu'
import ProjectList from '@/components/ProjectList.vue'
import SourceSettings from '@/components/SourceSettings.vue'
import ToolSettings from '@/components/ToolSettings.vue'
import GeneralSettings from '@/components/GeneralSettings.vue'
import { act, addProject, cancelScan, data, favoriteCount, initialize, native, notice, notify, scan, startScan } from '@/composables/useWorkspace'
import { ask, finishPrompt, prompt, promptValue } from '@/composables/useDialog'
import type { Group } from '@/lib/types'

/** 页面与分组独立保存，返回项目时保持搜索和分组上下文。 */
const page = ref<'projects' | 'sources' | 'tools' | 'general'>('projects'), view = ref('all')
/** 页面引用用于快捷键与未保存检查。 */
const projectList = ref<InstanceType<typeof ProjectList> | null>(null)
const sourceSettings = ref<InstanceType<typeof SourceSettings> | null>(null)
const toolSettings = ref<InstanceType<typeof ToolSettings> | null>(null)
/** 首次载入与失败重试状态。 */
const loading = ref(true), loaded = ref(false)
/** 系统配色监听器与扫描事件清理函数。 */
const systemTheme = window.matchMedia('(prefers-color-scheme: dark)')
let unlisten: (() => void) | undefined
const title = computed(() => view.value === 'all' ? '全部项目' : view.value === 'favorites' ? '收藏' : view.value === 'ungrouped' ? '未分组' : data.value.groups.find(g => g.id === view.value)?.name || '全部项目')
const ungroupedCount = computed(() => data.value.projects.filter(p => !p.groupId).length)
/** 切换根节点主题，使传送到 body 的弹层也能继承。 */
function applyTheme() { document.documentElement.classList.toggle('dark', data.value.settings.theme === 'dark' || data.value.settings.theme === 'system' && systemTheme.matches) }
watch(() => data.value.settings.theme, applyTheme, { immediate: true })
/** 加载应用，失败时保留可见重试入口。 */
async function load() { loading.value = true; try { unlisten?.(); unlisten = await initialize(); loaded.value = true } catch (error) { notify(`加载失败：${error}`, true) } finally { loading.value = false } }
/** 切换设置页前保护编辑草稿。 */
async function navigate(next: typeof page.value) {
  if (next === page.value) return
  if (page.value === 'sources' && !await sourceSettings.value?.canLeave()) return
  if (page.value === 'tools' && !await toolSettings.value?.canLeave()) return
  page.value = next
}
/** 新建或重命名单层分组。 */
async function editGroup(group?: Group) {
  const name = await ask({ title: group ? '重命名分组' : '新建分组', description: '分组只整理管理记录，不移动真实目录。', input: true, value: group?.name || '', confirm: '保存分组' })
  if (name !== null) await act({ type: 'save_group', group: { id: group?.id || crypto.randomUUID(), name } }, '分组已保存')
}
/** 删除分组保留项目，当前视图被删除时回到全部。 */
async function deleteGroup(group: Group) {
  const count = data.value.projects.filter(p => p.groupId === group.id).length
  if (await ask({ title: `删除“${group.name}”？`, description: `${count} 个项目将进入未分组，磁盘文件不受影响。`, confirm: '删除分组', danger: true })) {
    if (await act({ type: 'remove_group', id: group.id }, '分组已删除') && view.value === group.id) view.value = 'all'
  }
}
/** 只有无弹层时才接管搜索快捷键。 */
function shortcuts(event: KeyboardEvent) { if (event.ctrlKey && event.key.toLowerCase() === 'k' && !document.querySelector('[role="dialog"]')) { event.preventDefault(); void navigate('projects').then(() => projectList.value?.focusSearch()) } }
onMounted(() => { void load(); window.addEventListener('keydown', shortcuts); systemTheme.addEventListener('change', applyTheme) })
onUnmounted(() => { unlisten?.(); window.removeEventListener('keydown', shortcuts); systemTheme.removeEventListener('change', applyTheme) })
</script>

<template>
  <div class="app-shell">
    <aside class="sidebar">
      <div class="brand"><div class="brand-mark"><FolderOpen :size="22" /></div><span>Fast Project</span></div>
      <template v-if="page === 'projects'">
        <p class="nav-heading">项目工作台</p>
        <nav aria-label="项目视图"><button :class="['nav-item', { active: view === 'all' }]" @click="view = 'all'"><LayoutGrid class="icon" /><span>全部项目</span><span class="count">{{ data.projects.length }}</span></button><button :class="['nav-item', { active: view === 'favorites' }]" @click="view = 'favorites'"><Star class="icon" /><span>收藏</span><span class="count">{{ favoriteCount }}</span></button><button :class="['nav-item', { active: view === 'ungrouped' }]" @click="view = 'ungrouped'"><Folder class="icon" /><span>未分组</span><span class="count">{{ ungroupedCount }}</span></button></nav>
        <div class="sidebar-divider" /><div class="group-heading"><span>分组</span><button class="icon-button" aria-label="新建分组" @click="editGroup()"><Plus class="icon" /></button></div>
        <nav class="group-nav" aria-label="项目分组"><div v-for="group in data.groups" :key="group.id" class="group-nav-row" :class="{ active: view === group.id }"><button class="nav-item" @click="view = group.id"><Folder class="icon" /><span class="truncate">{{ group.name }}</span><span class="count">{{ data.projects.filter(p => p.groupId === group.id).length }}</span></button><DropdownMenu><DropdownMenuTrigger as-child><button class="group-menu icon-button" :aria-label="`${group.name} 分组操作`"><MoreHorizontal class="icon" /></button></DropdownMenuTrigger><DropdownMenuContent><DropdownMenuItem @select="editGroup(group)">重命名</DropdownMenuItem><DropdownMenuItem @select="act({ type: 'move_group', id: group.id, direction: -1 }, '')"><ArrowUp class="icon" />上移</DropdownMenuItem><DropdownMenuItem @select="act({ type: 'move_group', id: group.id, direction: 1 }, '')"><ArrowDown class="icon" />下移</DropdownMenuItem><DropdownMenuSeparator /><DropdownMenuItem class="text-destructive" @select="deleteGroup(group)">删除分组</DropdownMenuItem></DropdownMenuContent></DropdownMenu></div><p v-if="!data.groups.length" class="group-placeholder">创建分组，整理你的项目</p></nav>
      </template>
      <template v-else><button class="nav-item back-button" @click="navigate('projects')"><ArrowLeft class="icon" /><span>返回项目</span></button><p class="nav-heading">设置</p><nav aria-label="设置页面"><button :class="['nav-item', { active: page === 'sources' }]" @click="navigate('sources')"><FolderOpen class="icon" /><span>项目来源</span></button><button :class="['nav-item', { active: page === 'tools' }]" @click="navigate('tools')"><SquareTerminal class="icon" /><span>打开方式</span></button><button :class="['nav-item', { active: page === 'general' }]" @click="navigate('general')"><SlidersHorizontal class="icon" /><span>通用与外观</span></button></nav></template>
      <div class="sidebar-bottom"><button v-if="page === 'projects'" class="nav-item" @click="navigate('sources')"><Settings class="icon" /><span>设置</span></button><div class="local-label"><span class="local-dot" />{{ native ? '本地工作空间' : '界面预览' }}<span class="ml-auto">v0.1.0</span></div></div>
    </aside>
    <main class="main-area">
      <div v-if="!native" class="preview-banner"><CircleHelp :size="14" /><span>浏览器界面预览 · 示例资料可编辑，本机目录与工具启动请使用桌面应用</span></div>
      <div v-if="loading" class="empty"><LoaderCircle class="animate-spin mx-auto" /><p>正在加载项目工作台…</p></div>
      <div v-else-if="!loaded" class="empty"><h2>工作台暂时无法加载</h2><Button @click="load">重新加载</Button></div>
      <div v-else class="page-body" :class="{ 'project-page': page === 'projects' }">
        <header v-if="page === 'projects'" class="page-heading"><div><h1>{{ title }}</h1><p>集中管理你的本地项目</p></div><div class="actions"><Button variant="outline" :disabled="scan.running" @click="startScan()"><RefreshCw class="icon" :class="{ 'animate-spin': scan.running }" />刷新</Button><Button @click="addProject"><Plus class="icon" />添加项目</Button></div></header>
        <div v-show="page === 'projects'" class="project-list-holder"><ProjectList ref="projectList" :view="view" /></div>
        <SourceSettings v-if="page === 'sources'" ref="sourceSettings" /><ToolSettings v-if="page === 'tools'" ref="toolSettings" /><GeneralSettings v-if="page === 'general'" />
      </div>
      <footer class="app-status"><span v-if="scan.running" class="flex items-center gap-2"><LoaderCircle :size="13" class="animate-spin" />正在扫描 {{ scan.source }} · 已处理 {{ scan.processed }} 个目录</span><span v-else class="flex items-center gap-2"><CheckCircle2 :size="13" class="text-emerald-600" />{{ scan.cancelled ? '扫描已取消' : scan.processed ? `扫描完成 · 新增 ${scan.added} · 已有 ${scan.existing} · 跳过 ${scan.skipped} · 失败 ${scan.failed}` : '工作台已就绪' }}</span><button v-if="scan.running" class="text-primary" @click="cancelScan">取消扫描</button><span v-else>项目文件始终保留在原目录</span></footer>
    </main>
    <div v-if="notice" :role="notice.error ? 'alert' : 'status'" class="notification" :class="{ failure: notice.error }"><span>{{ notice.text }}</span><button class="icon-button" aria-label="关闭提示" @click="notice = null"><X class="icon" /></button></div>
    <Dialog :open="Boolean(prompt)" @update:open="!$event && finishPrompt(false)"><DialogContent><DialogHeader><DialogTitle>{{ prompt?.title }}</DialogTitle><DialogDescription>{{ prompt?.description }}</DialogDescription></DialogHeader><form @submit.prevent="finishPrompt(true)"><label v-if="prompt?.input" class="field">分组名称<input v-model="promptValue" maxlength="30" required autofocus /></label><div class="form-footer"><Button type="button" variant="outline" @click="finishPrompt(false)">取消</Button><Button type="submit" :variant="prompt?.danger ? 'destructive' : 'default'">{{ prompt?.confirm || '确认' }}</Button></div></form></DialogContent></Dialog>
  </div>
</template>

<style scoped>
.project-list-holder { display:flex; flex:1; min-height:0; flex-direction:column; }
.app-shell { height:100vh; display:flex; overflow:hidden; }.sidebar { width:216px; flex-shrink:0; padding:26px 12px 12px; display:flex; flex-direction:column; border-right:1px solid var(--border); background:var(--muted); }.brand { display:flex; align-items:center; gap:11px; padding:0 12px 24px; font-size:17px; font-weight:650; letter-spacing:-.4px; }.brand-mark { color:var(--primary); }.nav-heading { margin:0 12px 12px; font-size:12px; color:var(--muted-foreground); }.nav-item { display:flex; align-items:center; gap:10px; width:100%; border:0; background:transparent; padding:11px 12px; border-radius:6px; text-align:left; color:var(--foreground); font-size:13px; min-width:0; }.nav-item:hover { background:var(--accent); }.nav-item.active,.group-nav-row.active { color:var(--primary); background:var(--accent); }.nav-item>span:not(.count) { flex:1; }.count { font-size:11px; color:var(--muted-foreground); min-width:21px; text-align:center; }.active .count { color:var(--primary); }.sidebar-divider { border-top:1px solid var(--border); margin:23px 12px 12px; }.group-heading { display:flex; align-items:center; justify-content:space-between; padding:0 8px 5px 12px; font-size:12px; color:var(--muted-foreground); }.group-nav { overflow:auto; }.group-nav-row { display:flex; align-items:center; border-radius:6px; }.group-nav-row .nav-item { padding-right:2px; }.group-menu { width:25px; flex-shrink:0; }.group-placeholder { padding:10px 12px; color:var(--muted-foreground); font-size:12px; }.sidebar-bottom { margin-top:auto; padding-top:20px; }.local-label { display:flex; align-items:center; gap:6px; font-size:10px; padding:15px 12px 0; color:var(--muted-foreground); }.local-dot { width:5px; height:5px; border-radius:50%; background:#10b981; }.back-button { margin-bottom:26px; }.main-area { flex:1; min-width:0; display:flex; flex-direction:column; }.preview-banner { height:29px; flex-shrink:0; padding:0 28px; display:flex; align-items:center; gap:8px; font-size:11px; color:var(--muted-foreground); background:var(--muted); border-bottom:1px solid var(--border); }.page-body { padding:30px 28px 20px; flex:1; overflow:auto; min-height:0; }.page-body.project-page { display:flex; flex-direction:column; overflow:hidden; }.app-status { display:flex; justify-content:space-between; align-items:center; border-top:1px solid var(--border); padding:10px 28px; font-size:11px; color:var(--muted-foreground); flex-shrink:0; gap:16px; }.notification { position:fixed; bottom:48px; right:24px; display:flex; align-items:center; gap:14px; max-width:560px; z-index:100; padding:12px 14px 12px 18px; border:1px solid var(--border); border-radius:8px; background:var(--background); box-shadow:0 6px 30px #0002; font-size:13px; }.notification.failure { border-color:#ef4444; }.notification span { overflow-wrap:anywhere; white-space:pre-wrap; }
@media(max-width:1200px) { .sidebar { width:188px; }.page-body { padding:24px 20px 16px; }.brand { font-size:16px; }.preview-banner { font-size:10px; padding-inline:20px; } }
</style>
