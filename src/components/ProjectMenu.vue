<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { Code, Copy, FolderOpen, GitBranch, Pencil, Star, Terminal, Trash2, Wrench } from '@lucide/vue'
import { copyPath, data, defaultTool, launch, launching } from '@/composables/useWorkspace'
import type { Project, Tool } from '@/lib/types'

/** 菜单位置来自鼠标或键盘触发按钮，始终限制在应用窗口内。 */
const props = defineProps<{ project: Project; x: number; y: number }>()
/** 父组件持有详情草稿、路径修正与删除确认，菜单只负责触发操作。 */
const emit = defineEmits<{
  close: []; edit: []; repair: []; remove: []; git: []; move: [id: string | null]
}>()
/** 不过滤未标记为常用的工具，所有启用项目均可在此打开。 */
const tools = computed(() => data.value.tools.filter(t => t.enabled))
const menu = ref<HTMLDivElement>()
/** 工具快捷键只标在当前实际生效的默认项旁。 */
function shortcut(tool: Tool) {
  if (defaultTool(props.project, 'editor')?.id === tool.id) return '↵'
  if (defaultTool(props.project, 'terminal')?.id === tool.id) return 'Alt + ↵'
  return ''
}
/** 只处理菜单以外的点击，不阻断原始目标的动作。 */
function outside(event: Event) {
  if (!menu.value?.contains(event.target as Node)) emit('close')
}
/** 选择目标分组后立即复用批量修改接口。 */
function changeGroup(event: Event) {
  emit('move', (event.target as HTMLSelectElement).value || null)
  emit('close')
}
/** 上下键循环移动到可用操作，分组下拉框保留原生键盘语义。 */
function navigate(event: KeyboardEvent) {
  if (!menu.value || event.target instanceof HTMLSelectElement || !['ArrowUp', 'ArrowDown'].includes(event.key)) return
  event.preventDefault()
  const items = Array.from(menu.value.querySelectorAll<HTMLElement>('button:enabled, select'))
  const next = items.indexOf(event.target as HTMLElement) + (event.key === 'ArrowDown' ? 1 : -1)
  items[(items.length + next) % items.length]?.focus()
}
onMounted(() => {
  const el = menu.value!
  el.style.left = Math.max(4, Math.min(props.x, innerWidth - el.offsetWidth - 4)) + 'px'
  el.style.top = Math.max(4, Math.min(props.y, innerHeight - el.offsetHeight - 4)) + 'px'
  el.querySelector('button:enabled')?.scrollIntoView({ block: 'nearest' })
  el.querySelector<HTMLButtonElement>('button:enabled')?.focus({ preventScroll: true })
  document.addEventListener('pointerdown', outside, true)
  document.addEventListener('focusin', outside, true)
})
onBeforeUnmount(() => {
  document.removeEventListener('pointerdown', outside, true)
  document.removeEventListener('focusin', outside, true)
})
</script>

<template>
  <div ref="menu" class="ctx-menu" role="group" aria-label="项目操作" @keydown="navigate"
    @keydown.esc.stop.prevent="emit('close')" @contextmenu.prevent>
    <button v-for="tool in tools" :key="tool.id" class="ctx-item" :disabled="!project.available || !!launching"
      @click="launch(project, tool); emit('close')">
      <span class="ctx-l">
        <component :is="tool.kind === 'terminal' ? Terminal : tool.kind === 'editor' ? Code : FolderOpen" class="ic ic-xs" />
        {{ tool.name }}
        <Star v-if="tool.favorite" class="ic ic-xs" />
      </span>
      <small>{{ shortcut(tool) }}</small>
    </button>
    <button class="ctx-item" @click="emit('git'); emit('close')"><span class="ctx-l"><GitBranch class="ic ic-xs" />打开 Git 工作台</span></button>
    <div class="ctx-sep" />
    <button class="ctx-item" @click="copyPath(project.path); emit('close')"><span class="ctx-l"><Copy class="ic ic-xs" />复制路径</span></button>
    <button class="ctx-item" @click="emit('edit'); emit('close')"><span class="ctx-l"><Pencil class="ic ic-xs" />编辑资料与默认工具</span></button>
    <label class="ctx-item">移动到分组
      <select aria-label="移动到分组" class="mini-select" :value="project.groupId || ''" @change="changeGroup">
        <option value="">未分组</option>
        <option v-for="group in data.groups" :key="group.id" :value="group.id">{{ group.name }}</option>
      </select>
    </label>
    <button class="ctx-item" @click="emit('repair'); emit('close')"><span class="ctx-l"><Wrench class="ic ic-xs" />修正项目路径</span></button>
    <div class="ctx-sep" />
    <button class="ctx-item danger" @click="emit('remove'); emit('close')"><span class="ctx-l"><Trash2 class="ic ic-xs" />移除管理记录</span></button>
  </div>
</template>

<style scoped>
.ctx-menu { max-height: calc(100vh - 8px); overflow: auto; max-width: min(320px, 95vw); }
.ctx-l { overflow-wrap: anywhere; }
.ctx-item select { max-width: 130px; }
.ctx-item small { color: var(--ink-3); white-space: nowrap; }
</style>
