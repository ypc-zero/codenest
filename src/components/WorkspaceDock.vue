<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Folder, Layers, MoreHorizontal, PanelLeft, Plus, RefreshCw, Search, Settings, Star, X } from '@lucide/vue'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu'
import { act, cancelScan, data, favoriteCount, scan, startScan } from '@/composables/useWorkspace'
import { appearance } from '@/composables/useAppearance'
import { ask } from '@/composables/useDialog'
import { projectName } from '@/lib/projects'
import type { Group } from '@/lib/types'

/** 侧栏跟随已选项目视图，查看仓库时用仓库标识高亮子项。 */
defineProps<{ view: string; active: string }>()
/** 视图切换、项目定位和弹层请求交给同一个工作台处理。 */
const emit = defineEmits<{ show: [id: string]; jump: [id: string]; palette: []; settings: []; group: [group?: Group] }>()
/** 标签切换和窄轨折叠均不清除分组的展开状态。 */
const expanded = ref(new Set<string>())
/** 常用筛选项的计数只依赖业务快照。 */
const scopes = computed(() => [
  { id: 'all', name: '全部项目', icon: Layers, count: data.value.projects.length },
  { id: 'favorites', name: '收藏', icon: Star, count: favoriteCount.value },
  { id: 'ungrouped', name: '未分组', icon: Folder, count: data.value.projects.filter(p => !p.groupId).length },
])
/** 一次遍历建立目录索引，避免按分组重复扫描全部项目。 */
const directories = computed(() => {
  const groups = data.value.groups.map(group => ({ ...group, projects: [] as typeof data.value.projects }))
  const index = new Map(groups.map(group => [group.id, group]))
  for (const project of data.value.projects) {
    if (project.groupId) index.get(project.groupId)?.projects.push(project)
  }
  return groups
})

/** 选中分组时同步切回项目总览，窄轨不改变展开状态。 */
function toggleDirectory(id: string) {
  if (!appearance.collapsed && !expanded.value.delete(id)) expanded.value.add(id)
  emit('show', id)
}

/** 删除分组只解除归属，保留项目和磁盘内容。 */
async function deleteGroup(group: Group, count: number) {
  if (await ask({ title: '删除“' + group.name + '”？', description: count + ' 个项目将进入未分组，磁盘文件不受影响。', confirm: '删除分组', danger: true })) {
    await act({ type: 'remove_group', id: group.id }, '分组已删除')
  }
}
</script>

<template>
  <aside class="island dock" aria-label="导航">
    <div class="dock-top-row">
      <button class="dock-search" title="搜索与命令 (Ctrl+K)" @click="emit('palette')">
        <Search class="ic ic-sm"/><span>搜索 / 命令</span><span class="kbd">Ctrl K</span>
      </button>
      <button class="btn ghost xs icon" :title="appearance.collapsed ? '展开侧栏' : '折叠为窄轨'" @click="appearance.collapsed = !appearance.collapsed"><PanelLeft class="ic ic-sm"/></button>
    </div>
    <nav class="dock-nav" aria-label="项目视图">
      <button v-for="item in scopes" :key="item.id" class="nav-item" :class="{active:!active && view === item.id}" :title="item.name" @click="emit('show', item.id)">
        <span class="nav-l"><component :is="item.icon" class="ic ic-sm"/><span>{{ item.name }}</span></span><span class="nav-c">{{ item.count }}</span>
      </button>
      <div class="nav-label-row">
        <span class="nav-label">分组</span><button class="nav-add" title="新建分组" @click="emit('group')"><Plus class="ic ic-xs"/></button>
      </div>
      <div v-for="(group, i) in directories" :key="group.id">
        <div class="group-row">
          <button class="nav-item" :class="{active:!active && view === group.id}" :title="group.name"
            :aria-expanded="!appearance.collapsed && expanded.has(group.id)" @click="toggleDirectory(group.id)">
            <span class="nav-l">
              <template v-if="appearance.collapsed">{{ group.name.slice(0, 1) }}</template>
              <component v-else :is="expanded.has(group.id) ? ChevronDown : ChevronRight" class="ic ic-sm"/>
              <span>{{ group.name }}</span>
            </span>
            <span class="nav-c">{{ group.projects.length }}</span>
          </button>
          <DropdownMenu v-if="!appearance.collapsed">
            <DropdownMenuTrigger as-child><button class="group-menu icon-button" :aria-label="group.name + ' 分组操作'"><MoreHorizontal class="ic ic-sm"/></button></DropdownMenuTrigger>
            <DropdownMenuContent>
              <DropdownMenuItem @select="emit('group', { id: group.id, name: group.name })">重命名</DropdownMenuItem>
              <DropdownMenuItem :disabled="i === 0" @select="act({ type: 'move_group', id: group.id, direction: -1 }, '')"><ArrowUp class="ic"/>上移</DropdownMenuItem>
              <DropdownMenuItem :disabled="i === directories.length - 1" @select="act({ type: 'move_group', id: group.id, direction: 1 }, '')"><ArrowDown class="ic"/>下移</DropdownMenuItem>
              <DropdownMenuSeparator/><DropdownMenuItem class="text-destructive" @select="deleteGroup(group, group.projects.length)">删除分组</DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
        <div v-if="expanded.has(group.id) && !appearance.collapsed" class="sublist">
          <button v-for="p in group.projects" :key="p.id" class="sub-item" :title="p.path" :aria-current="active === p.id" @click="emit('jump', p.id)">
            <span class="dot" :class="p.available ? 'dot-ok' : 'dot-warn'"/><span class="truncate">{{ projectName(p) }}</span>
          </button>
          <span v-if="!group.projects.length" class="nav-label">暂无项目</span>
        </div>
      </div>
    </nav>
    <div v-if="scan.running" class="scan-card" role="status">
      <div class="scan-top"><span class="truncate">正在扫描 {{ scan.source }}</span><button class="tab-x" title="取消扫描" @click="cancelScan"><X class="ic ic-xs"/></button></div>
      <div class="scan-meta">已遍历 {{ scan.processed }} · 新增 {{ scan.added }} · 跳过 {{ scan.skipped }} · 失败 {{ scan.failed }}</div>
    </div>
    <div class="dock-foot">
      <button class="btn ghost xs preferences" title="设置 (Ctrl+,)" @click="emit('settings')"><Settings class="ic ic-sm"/><span class="dock-foot-txt">设置</span></button>
      <button v-if="!scan.running" class="btn ghost xs icon" title="刷新项目来源" @click="startScan()"><RefreshCw class="ic ic-sm"/></button>
      <button v-else-if="appearance.collapsed" class="btn ghost xs icon" title="取消扫描" @click="cancelScan"><X class="ic ic-sm"/></button>
    </div>
  </aside>
</template>

<style scoped>
.dock-nav > * { flex:none; min-width:0; }
.group-row { position:relative; }
.group-menu { position:absolute; right:2px; top:50%; transform:translateY(-50%); opacity:0; }
.group-row:is(:hover,:focus-within) .group-menu, .group-menu[data-state=open] { opacity:1; }
.group-row:is(:hover,:focus-within) .nav-c, .group-row:has([data-state=open]) .nav-c { visibility:hidden; }
.sub-item[aria-current=true] { background:var(--sel-bg); }
.preferences { flex:1; justify-content:flex-start; }
.dock-collapsed .dock-foot { flex-direction:column; }
.dock-collapsed .preferences, .dock-collapsed .dock-search { flex:none; width:100%; justify-content:center; }
.dock-collapsed .nav-label-row { justify-content:center; }
</style>
