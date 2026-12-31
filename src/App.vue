<script setup lang="ts">
import { computed, nextTick, onMounted, onUnmounted, ref, shallowRef, watch } from 'vue'
import { CircleAlert, LoaderCircle, X } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import CommandPalette from '@/components/CommandPalette.vue'
import GitCloneDialog from '@/components/GitCloneDialog.vue'
import GitWorkbench from '@/components/GitWorkbench.vue'
import ProjectList from '@/components/ProjectList.vue'
import SettingsDialog from '@/components/SettingsDialog.vue'
import WindowBar from '@/components/WindowBar.vue'
import WorkspaceDock from '@/components/WorkspaceDock.vue'
import { resourceDock } from '@/composables/useGitResourceDock'
import { appearance, useAppearance } from '@/composables/useAppearance'
import { useGitClone } from '@/composables/useGitClone'
import { act, data, initialize, notice, notify } from '@/composables/useWorkspace'
import { ask, finishPrompt, prompt, promptValue } from '@/composables/useDialog'
import type { Group } from '@/lib/types'
import { updateGitTabs, type GitTabStatus } from '@/lib/gitTabs'

useAppearance()
/** 加载失败可以原地重试，不把空快照作为真实工作区开放编辑。 */
const loading = ref(true)
const loaded = ref(false)
let unlisten: (() => void) | undefined
/** 清单保活，筛选范围与正在查看的 Git 标签相互独立。 */
const projectList = ref<InstanceType<typeof ProjectList>>()
const view = ref('all')
const active = ref('')
/** 标签只保存稳定标识。名称、路径和可用性始终取最新快照。 */
const tabIds = ref<string[]>([])
const drafts = ref(new Set<string>())
/** 仅在标签存活期间保留最近一次仓库状态，项目关闭或修正路径后立即移除。 */
const gitTabs = ref(new Map<string, GitTabStatus>())
const projectIndex = computed(() => new Map(data.value.projects.map(p => [p.id, p])))
const tabs = computed(() => tabIds.value.flatMap(id => projectIndex.value.get(id) ?? []))
/** 为 null 时不挂载弹窗，避免遮挡底层快捷键或重置当前页面。 */
const settings = ref<'sources' | 'tools' | 'general' | null>(null)
const palette = ref<string | null>(null)
/** 每次打开独立创建克隆表单，关闭后连同预览令牌一起销毁。 */
const cloning = shallowRef<ReturnType<typeof useGitClone> | null>(null)

/** 订阅扫描事件并获取首次快照。 */
async function load() {
  loading.value = true
  try {
    unlisten?.()
    unlisten = await initialize()
    loaded.value = true
  } catch (error) {
    notify('加载失败：' + String(error), true)
  } finally { loading.value = false }
}

/** 仅用户主动打开仓库时挂载 Git 工作台。 */
function selectTab(id: string) {
  if (id && !projectIndex.value.has(id)) return
  if (id && !tabIds.value.includes(id)) tabIds.value.push(id)
  active.value = id
}

/** 关闭后台标签不改变当前页，前台标签优先选右邻，其次左邻。 */
function closeTab(id: string) {
  const index = tabIds.value.indexOf(id)
  if (index < 0) return
  tabIds.value.splice(index, 1)
  drafts.value.delete(id)
  gitTabs.value.delete(id)
  if (active.value === id) active.value = tabIds.value[index] ?? tabIds.value[index - 1] ?? ''
}

/** 删除项目、分组或导入配置时，丢弃已不存在的导航目标。 */
watch(projectIndex, (index, previous) => {
  for (const id of [...tabIds.value]) {
    if (!index.has(id)) closeTab(id)
    else if (index.get(id)?.path !== previous.get(id)?.path) gitTabs.value.delete(id)
  }
  if (!['all', 'favorites', 'ungrouped'].includes(view.value) &&
    !data.value.groups.some(g => g.id === view.value)) view.value = 'all'
})

/** 根据快捷键方向循环选择，项目总览同样参与切换。 */
function cycleTab(reverse: boolean) {
  const ids = ['', ...tabIds.value]
  const step = reverse ? -1 : 1
  selectTab(ids[(ids.indexOf(active.value) + ids.length + step) % ids.length])
}

/** 切回当前项目行，保持列表原有筛选与滚动位置。 */
async function back() {
  const previous = active.value
  selectTab('')
  await nextTick()
  const row = document.getElementById('row-' + previous)
  if (row) row.focus({ preventScroll: true })
  else projectList.value?.focusSearch()
}

/** 先让总览可见，再测量虚拟列表并定位项目。 */
async function jump(id: string) {
  selectTab('')
  await nextTick()
  await projectList.value?.focusProject(id)
}

/** 添加已存在的目录时，沿用后端返回的真实标识进行定位。 */
async function add() {
  selectTab('')
  await nextTick()
  await projectList.value?.addAndLocate()
}

/** 总览和命令面板共用同一入口。保留原标签，只有显式定位或打开工作台时才切换。 */
function openClone() {
  if (!cloning.value) cloning.value = useGitClone()
}

/** 新建或重命名分组，只提交模型字段，不把侧栏派生信息写入配置。 */
async function editGroup(group?: Group) {
  const name = await ask({
    title: group ? '重命名分组' : '新建分组', description: '分组只整理管理记录，不移动真实目录。',
    input: true, value: group?.name || '', confirm: '保存分组',
  })
  if (name !== null) await act({ type: 'save_group', group: { id: group?.id || crypto.randomUUID(), name } }, '分组已保存')
}

/** 模态框和输入法优先处理键盘，防止后台标签接收到前台的操作。 */
function shortcuts(event: KeyboardEvent) {
  if (!loaded.value || event.defaultPrevented || event.isComposing || settings.value || cloning.value || palette.value !== null ||
    prompt.value || document.querySelector('dialog[open], [role="dialog"], [role="menu"]')) return
  const key = event.key.toLowerCase()
  if (event.ctrlKey && !event.altKey && key === 'k') palette.value = ''
  else if (event.ctrlKey && key === ',') settings.value = 'sources'
  else if (event.ctrlKey && key === 'tab') cycleTab(event.shiftKey)
  else if (event.ctrlKey && key === 'w' && active.value) closeTab(active.value)
  else {
    if (!active.value) projectList.value?.handleShortcut(event)
    return
  }
  event.preventDefault()
}
onMounted(() => { void load(); window.addEventListener('keydown', shortcuts) })
onUnmounted(() => { unlisten?.(); window.removeEventListener('keydown', shortcuts) })
</script>

<template>
  <div class="app-mount">
    <WindowBar :tabs="tabs" :active="active" :drafts="drafts" :statuses="gitTabs" @select="selectTab" @close="closeTab" />
    <div v-if="!loaded" class="empty-state">
      <template v-if="loading"><LoaderCircle class="ic animate-spin"/><p>正在加载项目工作台…</p></template>
      <template v-else><CircleAlert class="ic"/><h3>工作台暂时无法加载</h3><button class="btn primary" @click="load">重新加载</button></template>
    </div>
    <main v-else class="shell" :class="{ 'dock-collapsed': appearance.collapsed && !resourceDock.shown,
      'project-rail': appearance.collapsed, 'resource-inline': resourceDock.shown && !resourceDock.overlay,
      'resource-overlay': resourceDock.overlay && resourceDock.shown }">
      <WorkspaceDock :active="active" :view="view" @show="view = $event; selectTab('')" @jump="jump"
        @group="editGroup" @palette="palette = ''" @settings="settings = 'sources'" />
      <ProjectList v-show="!active" ref="projectList" :view="view" @show-all="view = 'all'" @open-git="selectTab"
        @open-palette="palette = '>'" @open-add="add" @open-clone="openClone" />
      <!-- 保留各仓库历史位置、提交草稿和差异选择，只向前台工作台派发快捷键。 -->
      <GitWorkbench v-for="project in tabs" v-show="active === project.id" :key="project.id" :project="project"
        :visible="active === project.id" :tab-paths="tabs.map(tab => tab.path)" @open-git="selectTab"
        :active="active === project.id && !settings && !cloning && palette === null && !prompt"
        @status="updateGitTabs(gitTabs, project.id, $event)"
        @draft="$event ? drafts.add(project.id) : drafts.delete(project.id)" @back="back" />
    </main>
    <CommandPalette v-if="palette !== null" :initial="palette" @close="palette = null" @add="add" @group="editGroup()"
      @settings="settings = 'sources'" @jump="jump" @git="selectTab" @clone="openClone" />
    <GitCloneDialog v-if="cloning" :state="cloning" @close="cloning = null" @locate="jump" @open-git="selectTab" @add="add" />
    <SettingsDialog v-if="settings" :initial="settings" @close="settings = null" />
    <div v-if="notice && !settings && !cloning" :role="notice.error ? 'alert' : 'status'" class="toast">
      <CircleAlert v-if="notice.error" class="ic"/><span>{{ notice.text }}</span>
      <button v-if="notice.undo" @click="notice.undo">撤销</button>
      <button aria-label="关闭提示" @click="notice = null"><X class="ic ic-xs"/></button>
    </div>
    <Dialog :open="Boolean(prompt)" @update:open="!$event && finishPrompt(false)">
      <DialogContent class="sm:max-w-sm">
        <DialogHeader><DialogTitle>{{ prompt?.title }}</DialogTitle><DialogDescription>{{ prompt?.description }}</DialogDescription></DialogHeader>
        <form @submit.prevent="finishPrompt(true)">
          <label v-if="prompt?.input" class="field">分组名称<input v-model="promptValue" maxlength="30" required autofocus /></label>
          <div class="form-footer">
            <button type="button" class="btn" @click="finishPrompt(false)">取消</button>
            <button type="submit" class="btn" :class="prompt?.danger ? 'danger' : 'primary'">{{ prompt?.confirm || '确认' }}</button>
          </div>
        </form>
      </DialogContent>
    </Dialog>
  </div>
</template>

<style scoped>
.app-mount { height:100%; }
.shell { grid-template-rows:minmax(0, 1fr); }
.toast { max-width:min(560px, 90vw); overflow-wrap:anywhere; }
.toast button { flex:none; }
</style>
