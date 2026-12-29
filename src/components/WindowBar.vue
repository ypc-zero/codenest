<script setup lang="ts">
import { ref, watch } from 'vue'
import { GitBranch, LayoutGrid, Minus, Square, X } from '@lucide/vue'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { appearance, densities, effectiveTone, radii, setTone, tones } from '@/composables/useAppearance'
import { native, notify, pending } from '@/composables/useWorkspace'
import type { Project } from '@/lib/types'
import { projectName } from '@/lib/projects'
import { describeGitTab, type GitTabStatus } from '@/lib/gitTabs'

/** 父级持有业务标签；总览始终存在，用空标识表示。 */
const props = defineProps<{ tabs: Project[]; active: string; drafts: Set<string>; statuses: Map<string, GitTabStatus> }>()
/** 标签选择和关闭由工作台统一处理，鼠标与快捷键使用相同规则。 */
const emit = defineEmits<{ select: [id: string]; close: [id: string] }>()
/** 标签区仅横向滚动，不改变项目列表和 Git 的滚动位置。 */
const strip = ref<HTMLElement>()
watch(() => [props.active, props.tabs, props.statuses.get(props.active)], () => {
  strip.value?.querySelector('.active')?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
}, { flush: 'post' })

/** 标签项目名称始终优先，隐藏标签的摘要仅代表上次读取结果。 */
function tabLabel(project: Project) {
  return [projectName(project), describeGitTab(props.statuses.get(project.id)),
    props.drafts.has(project.id) ? '有提交草稿' : ''].filter(Boolean).join('，')
}

/** 窗口命令仅在桌面进程中调用，失败时提供可见反馈。 */
async function control(action: 'minimize' | 'toggleMaximize' | 'close' | 'startDragging') {
  if (!native) return
  try { await getCurrentWindow()[action]() }
  catch (error) { notify('窗口操作失败：' + String(error), true) }
}

/** 品牌与标签栏空白处支持按住拖动和双击最大化，按钮不触发拖动。 */
function drag(event: MouseEvent) {
  if (event.button !== 0 || (event.target as Element).closest('button, .tb-tab, .tb-tweak')) return
  void control(event.detail === 2 ? 'toggleMaximize' : 'startDragging')
}

/** 鼠标滚轮浏览溢出的标签，触控板原生横向滚动不拦截。 */
function wheel(event: WheelEvent) {
  if (!strip.value || event.deltaX || !event.deltaY) return
  strip.value.scrollLeft += event.deltaY
}
</script>

<template>
  <header class="titlebar" aria-label="窗口与标签栏" @mousedown="drag">
    <div class="tb-brand">
      <span class="brand-mark" aria-hidden="true"><svg viewBox="0 0 256 256" class="ic ic-sm" fill="none"><path d="M122 54 H82 C66 54 54 66 54 82 V174 C54 190 66 202 82 202 H174 C190 202 202 190 202 174 V134" stroke="currentColor" stroke-width="28" stroke-linecap="round" stroke-linejoin="round"/><rect x="122" y="54" width="76" height="76" rx="20" fill="var(--brand-core)"/></svg></span>
      <strong>CodeNest</strong>
      <span v-if="!native" class="preview-label" title="示例资料与本机数据隔离，启动工具和扫描请使用桌面应用">预览</span>
    </div>
    <nav ref="strip" class="tb-tabs" aria-label="打开的项目" @wheel="wheel">
      <button class="tb-tab" :class="{ active: !active }" :aria-current="!active ? 'page' : undefined" @click="emit('select', '')">
        <LayoutGrid class="ic ic-xs" />项目总览
      </button>
      <div v-for="project in tabs" :key="project.id" class="tb-tab repository-tab"
        :class="{ active: active === project.id }" @mousedown.middle.prevent @auxclick.middle.prevent="emit('close', project.id)">
        <button class="tab-select" :title="tabLabel(project) + '\n' + project.path + '（中键或 Ctrl+W 关闭）'" :aria-label="tabLabel(project)"
          :aria-current="active === project.id ? 'page' : undefined" @click="emit('select', project.id)">
          <span class="tb-tab-lbl">{{ projectName(project) }}</span>
          <template v-if="statuses.has(project.id)">
            <GitBranch class="ic ic-xs tab-git" />
            <span class="tab-branch mono">{{ statuses.get(project.id)?.branch }}</span>
            <span v-if="statuses.get(project.id)?.changed" class="tab-changes">{{ statuses.get(project.id)?.changed }}</span>
          </template>
          <span v-if="drafts.has(project.id)" class="dirty-dot" title="有未提交草稿" />
        </button>
        <button class="tab-x" :aria-label="'关闭 ' + projectName(project)" @click="emit('close', project.id)"><X class="ic ic-xs" /></button>
      </div>
    </nav>
    <div class="tb-tweak">
      <div class="seg" role="group" aria-label="配色">
        <button v-for="(label, key) in tones" :key="key" :disabled="pending > 0" :class="{ active: effectiveTone === key }" :aria-pressed="effectiveTone === key" @click="setTone(key)">
          <span :class="['sw', 'sw-' + key]" />{{ label }}
        </button>
      </div>
      <div class="seg" role="group" aria-label="密度">
        <button v-for="(label, key) in densities" :key="key" :class="{ active: appearance.density === key }" :aria-pressed="appearance.density === key" @click="appearance.density = key">{{ label }}</button>
      </div>
      <div class="seg" role="group" aria-label="圆角">
        <button v-for="(label, key) in radii" :key="key" :class="{ active: appearance.radius === key }" :aria-pressed="appearance.radius === key" @click="appearance.radius = key">{{ label }}</button>
      </div>
    </div>
    <div v-if="native" class="win-ctls">
      <button class="win-btn" title="最小化" @click="control('minimize')"><Minus :size="14"/></button>
      <button class="win-btn" title="最大化或还原" @click="control('toggleMaximize')"><Square :size="11"/></button>
      <button class="win-btn close" title="关闭窗口" @click="control('close')"><X :size="15"/></button>
    </div>
  </header>
</template>

<style scoped>
/* 标签区保留一段可拖动空白，关闭按钮不参与长文本收缩。 */
.tb-tabs { scroll-padding-right:22px; margin-right:24px; }
.tab-select { display:inline-flex; min-width:0; gap:5px; align-items:center; height:100%; }
.repository-tab { max-width:224px; padding-right:5px; }
.tb-tab-lbl { flex:0 1 auto; min-width:2em; }
.tab-git { flex:none; color:var(--ink-2); margin-right:-3px; }
.tab-branch { min-width:2em; max-width:76px; font-size:10.5px; color:var(--ink-2); overflow:hidden; text-overflow:ellipsis; }
.tab-changes { flex:none; font-size:10.5px; line-height:15px; padding:0 4px; border-radius:var(--r-chip); background:var(--soft); font-variant-numeric:tabular-nums; }
.tab-x { flex:none; }
.preview-label { color:var(--ink-2); font-size:10px; }
</style>
