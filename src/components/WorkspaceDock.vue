<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { GitBranch } from '@lucide/vue'
import { minimum, resourceDock, useGitResourceDock } from '@/composables/useGitResourceDock'
import { ArrowDown, ArrowUp, ChevronDown, ChevronRight, Folder, Layers, MoreHorizontal, PanelLeft, Plus, RefreshCw, Search, Settings, Star } from '@lucide/vue'
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuSeparator, DropdownMenuTrigger } from '@/components/ui/dropdown-menu'
import ScanStatus from './ScanStatus.vue'
import { act, data, favoriteCount, pending, scanBusy, startScan } from '@/composables/useWorkspace'
import { appearance } from '@/composables/useAppearance'
import { ask } from '@/composables/useDialog'
import { projectName } from '@/lib/projects'
import type { Group } from '@/lib/types'

/** 侧栏跟随已选项目视图，查看仓库时用仓库标识高亮子项。 */
const props = defineProps<{ view: string; active: string }>()
/** 固定占位保持右侧网格稳定，覆盖时只改变内部导航的位置。 */
const slot = ref<HTMLElement>()
const { enabled, narrow, shown, width, limit, trigger, select, resize, restore } =
  useGitResourceDock(() => props.active, slot)
/** 项目窄轨的设置在资源模式下暂停生效。 */
const rail = computed(() => appearance.collapsed && !shown.value)
/** 收窄时仅在焦点原本位于侧栏时归还，避免打断提交说明输入。 */
watch(narrow, small => {
  if (small && resourceDock.available && slot.value?.querySelector('#git-resource-host')?.contains(document.activeElement)) restore()
})

/** 子菜单先处理冒泡事件，输入法取消组合时保留面板。 */
function escape(event: KeyboardEvent) {
  if (!narrow.value || !shown.value || event.defaultPrevented || event.isComposing) return
  event.preventDefault()
  resourceDock.close()
}

/** 用捕获点和起始宽度的差值调宽，避免按下手柄时发生跳动。 */
let origin = 0
/** 只允许主指针的左键开始调整。 */
function startResize(event: PointerEvent) {
  if (event.button !== 0 || !event.isPrimary) return
  origin = event.clientX - width.value
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
}

/** 仅响应当前手柄捕获的指针，释放或取消后由浏览器自动解除捕获。 */
function moveResize(event: PointerEvent) {
  if ((event.currentTarget as HTMLElement).hasPointerCapture(event.pointerId)) resize(event.clientX - origin)
}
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
  <div ref="slot" class="dock-slot" :style="{ '--resource-width': width + 'px' }">
    <div v-if="shown && narrow" class="resource-shade" @click="resourceDock.close()" />
  <aside class="island dock" aria-label="导航" @keydown.esc="escape">
    <div v-if="enabled" class="dock-modes" role="group" aria-label="左栏内容">
      <button v-show="!rail" :aria-pressed="!shown" @click="select(false)">项目</button>
      <button ref="trigger" title="Git 资源" aria-label="Git 资源" aria-controls="git-resource-host"
        :aria-expanded="shown" @click="select(true)">
        <GitBranch v-if="rail" class="ic ic-sm"/><template v-else>Git 资源</template>
      </button>
    </div>
    <div v-show="!shown" class="dock-top-row">
      <button class="dock-search" title="搜索与命令 (Ctrl+K)" @click="emit('palette')">
        <Search class="ic ic-sm"/><span>搜索 / 命令</span><span class="kbd">Ctrl K</span>
      </button>
      <button class="btn ghost xs icon" :title="appearance.collapsed ? '展开侧栏' : '折叠为窄轨'" @click="appearance.collapsed = !appearance.collapsed"><PanelLeft class="ic ic-sm"/></button>
    </div>
    <!-- 工作台通过 Teleport 挂载到唯一宿主，切换布局时保留原节点和滚动。 -->
    <div v-show="shown" id="git-resource-host" />
    <nav v-show="!shown" class="dock-nav" aria-label="项目视图">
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
    <ScanStatus v-if="scanBusy && !rail" placement="dock" />
    <div class="dock-foot">
      <button class="btn ghost xs preferences" title="设置 (Ctrl+,)" @click="emit('settings')"><Settings class="ic ic-sm"/><span class="dock-foot-txt">设置</span></button>
      <button v-if="!scanBusy" class="btn ghost xs icon" title="刷新项目来源" aria-label="刷新项目来源"
        :disabled="pending > 0" @click="startScan()"><RefreshCw class="ic ic-sm"/></button>
      <ScanStatus v-else-if="rail" placement="rail" />
      <button v-if="shown" class="btn ghost xs" @click="narrow ? resourceDock.close() : select(false)">收起</button>
    </div>
  </aside>
    <div v-if="shown && !narrow" class="resource-resize" tabindex="0" role="separator"
      aria-label="Git 资源栏宽度" aria-orientation="vertical" aria-controls="git-resource-host"
      :aria-valuemin="minimum" :aria-valuemax="limit" :aria-valuenow="width" title="拖动调整栏宽，双击复原"
      @pointerdown="startResize" @pointermove="moveResize" @dblclick="resize()"
      @keydown.left.prevent="resize(width - 12)" @keydown.right.prevent="resize(width + 12)" />
  </div>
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
