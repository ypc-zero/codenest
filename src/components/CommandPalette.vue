<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch, type Component } from 'vue'
import { Command, Folder, FolderDown, List, Plus, RefreshCw, Settings, Sun } from '@lucide/vue'
import { appearance, setTone, tones } from '@/composables/useAppearance'
import { data, defaultTool, launch, notify, startScan } from '@/composables/useWorkspace'
import { filterProjects, projectName } from '@/lib/projects'
import type { Project } from '@/lib/types'

/** 从筛选框输入 > 时直接展示命令。 */
const props = defineProps<{ initial: string }>()
/** 先关闭面板再请求新对话框，避免两个焦点范围重叠。 */
const emit = defineEmits<{
  close: []; settings: []; group: []; add: []; jump: [id: string]; git: [id: string]
  /** 打开独立的克隆表单，不使用命令面板中的搜索内容作为仓库地址。 */ clone: []
}>()
/** 命令与项目统一为可执行项，副标题只在匹配项目时使用。 */
interface Item {
  /** 候选图标。 */ icon: Component
  /** 命令或项目显示名。 */ label: string
  /** 可选的命令检索别名，方便用 Git 命令名称定位操作。 */ keywords?: string
  /** 右侧的类别或状态。 */ hint: string
  /** 路径用于区分同名项目。 */ path?: string
  /** 选择后的真实操作。 */ run: (event: KeyboardEvent | MouseEvent) => void
}

/** 原生模态框限制焦点范围，输入框保持焦点以连续输入。 */
const dialog = ref<HTMLDialogElement>()
const input = ref<HTMLInputElement>()
const query = ref(props.initial)
const index = ref(0)
/** 复用全局默认工具配置；项目路径失效时定位到记录供修复。 */
function open(project: Project, e: KeyboardEvent | MouseEvent) {
  if (e.shiftKey) return emit('git', project.id)
  emit('jump', project.id)
  if (!project.available) return notify('目录不可用，请在项目菜单中修正路径。', true)
  const tool = defaultTool(project, e.altKey ? 'terminal' : 'editor')
  if (tool) void launch(project, tool)
  else notify('请先在设置中选择已启用的默认工具。', true)
}

/** 命令按名称或别名匹配，项目沿用项目总览的多词规则。 */
const items = computed<Item[]>(() => {
  const text = query.value.trim()
  const key = text.replace(/^>/, '').trim().toLocaleLowerCase()
  const commands: Item[] = [
    { icon: Plus, label: '添加项目', hint: '目录', run: () => emit('add') },
    { icon: FolderDown, label: '克隆仓库', keywords: 'git clone', hint: 'Git', run: () => emit('clone') },
    { icon: RefreshCw, label: '刷新全部来源', hint: '扫描', run: () => void startScan() },
    { icon: Plus, label: '新建分组', hint: '整理', run: () => emit('group') },
    { icon: Settings, label: '打开设置', hint: 'Ctrl + ,', run: () => emit('settings') },
    ...Object.entries(tones).map(([tone, label]) => ({
      icon: Sun, label: '切换配色 · ' + label, hint: '外观',
      run: () => void setTone(tone as keyof typeof tones),
    })),
    { icon: List, label: '切换密度 · ' + (appearance.density === 'dense' ? '紧凑' : '极致'), hint: '外观',
      run: () => { appearance.density = appearance.density === 'dense' ? 'compact' : 'dense' } },
  ]
  const matched = commands.filter(c => c.label.toLocaleLowerCase().includes(key) || c.keywords?.includes(key))
  if (text.startsWith('>')) return matched
  const projects = filterProjects(data.value.projects, { query: text, view: 'all', source: '', status: 'all', sort: 'recent' })
  return projects.slice(0, 7).map<Item>(p => ({
    icon: Folder, label: projectName(p), hint: p.available ? '打开' : '失效', path: p.path, run: e => open(p, e),
  })).concat(key ? matched : matched.slice(0, 5))
})
watch(items, () => { index.value = 0 })
/** 关闭时立即释放模态焦点，让调用者继续打开其他弹窗或聚焦列表。 */
function close() {
  dialog.value?.close()
  emit('close')
}
/** 仅响应已结束输入法合成的选择操作。 */
function execute(item: Item | undefined, event: KeyboardEvent | MouseEvent) {
  if (!item) return
  close()
  item.run(event)
}
/** 键盘选中超出当前视口时，只滚动候选区。 */
function keydown(event: KeyboardEvent) {
  if (event.isComposing || !items.value.length) return
  if (event.key === 'Enter') {
    event.preventDefault()
    execute(items.value[index.value], event)
  } else if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
    event.preventDefault()
    const count = items.value.length
    index.value = (index.value + count + (event.key === 'ArrowDown' ? 1 : -1)) % count
    void nextTick(() => dialog.value?.querySelector('.active')?.scrollIntoView({ block: 'nearest' }))
  }
}
onMounted(() => { dialog.value?.showModal(); input.value?.focus() })
onBeforeUnmount(() => dialog.value?.close())
</script>
<template>
  <dialog ref="dialog" class="palette" aria-label="命令面板" @cancel.prevent="close" @click.self="close">
    <div class="palette-in">
      <Command class="ic ic-sm"/>
      <input ref="input" v-model="query" aria-label="搜索项目或命令" role="combobox" aria-expanded="true"
        aria-controls="commands" :aria-activedescendant="items.length ? 'command-' + index : undefined"
        autocomplete="off" placeholder="搜索项目，或输入 > 运行快捷命令…" @keydown="keydown">
    </div>
    <div id="commands" class="palette-list" role="listbox">
      <button v-for="(item, i) in items" :id="'command-' + i" :key="i" class="pal-item" :class="{active:index===i}"
        tabindex="-1" role="option" :aria-selected="i===index" @click="execute(item, $event)">
        <span class="pal-l"><component :is="item.icon" class="ic ic-sm"/><span>{{ item.label }}</span><span v-if="item.path" class="mono path">{{ item.path }}</span></span>
        <span class="hint">{{ item.hint }}</span>
      </button>
      <p v-if="!items.length" class="empty">无匹配结果</p>
    </div>
    <div class="pal-foot"><span>↑↓ 选择 · Enter 执行 · Esc 关闭</span><span>Alt + Enter 终端 · Shift + Enter Git</span></div>
  </dialog>
</template>
<style scoped>
dialog.palette { margin: min(12vh, 72px) auto auto; padding:0; width:min(520px,92vw); border:none; color:var(--ink); }
dialog::backdrop { background:rgb(15 23 42 / 22%); backdrop-filter:blur(2px); }
.hint, .path { color:var(--ink-2); font-size:10.5px; }
.hint { flex:none; }
.path { flex:1; }
.pal-item { flex:none; }
</style>
