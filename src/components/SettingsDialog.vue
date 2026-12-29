<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { ArrowLeft, Code, Folder, Settings, X } from '@lucide/vue'
import { notice, pending, scan } from '@/composables/useWorkspace'
import GeneralSettings from './GeneralSettings.vue'
import SourceSettings from './SourceSettings.vue'
import ToolSettings from './ToolSettings.vue'

/** 同一个原生对话框承载分类、编辑、忽略列表和导入预览，避免弹窗叠加。 */
const pages = {
  sources: { label: '项目来源', icon: Folder, component: SourceSettings },
  tools: { label: '打开方式', icon: Code, component: ToolSettings },
  general: { label: '通用与外观', icon: Settings, component: GeneralSettings },
}
/** 设置分类与离开意图。关闭和返回分开，避免按一次 Esc 丢弃整层设置。 */
type Page = keyof typeof pages
type Destination = Page | 'close' | 'back'
/** 各分类仅向弹窗暴露导航与草稿控制，实际校验和写入由分类处理。 */
interface SettingsPanel {
  /** 详情页标题。为空时位于当前分类主页。 */
  title: string
  /** 取消当前详情，返回分类主页。 */
  back: () => void
  /** 未提交的来源或工具草稿。 */
  dirty?: boolean
  /** 校验成功且快照已写入时返回 true。 */
  save?: () => Promise<boolean>
}
const props = defineProps<{ initial: Page }>()
const emit = defineEmits<{ close: [] }>()
/** 原生模态对话框负责限制 Tab 焦点范围及隔离底层操作。 */
const dialog = ref<HTMLDialogElement>()
const panel = ref<SettingsPanel>()
const page = ref<Page>(props.initial)
/** 离开时仅登记目标，等待用户明确选择保存或放弃。 */
const destination = ref<Destination | null>(null)
const saving = ref(false)
const busy = computed(() => saving.value || pending.value > 0)
const canSave = computed(() => !busy.value && !(page.value === 'sources' && scan.value.running))
const discardText = computed(() => {
  if (!destination.value) return '撤销修改'
  return destination.value === 'close' ? '放弃并关闭' : destination.value === 'back' ? '放弃并返回' : '放弃并切换'
})

/** 写入过程中不卸载表单，失败时保留原始输入与校验提示。 */
function go(target: Destination) {
  destination.value = null
  if (target === 'close') emit('close')
  else if (target === 'back') panel.value?.back()
  else page.value = target
}
/** 分类切换、关闭按钮和遮罩共用未保存保护。 */
function request(target: Destination) {
  if (busy.value) return
  if (target === page.value && !panel.value?.title) return
  if (target === page.value) target = 'back'
  if (panel.value?.dirty) destination.value = target
  else go(target)
}
/** 保存按钮既可直接保存，也可在保存成功后继续用户刚请求的导航。 */
async function save() {
  if (!canSave.value || !panel.value?.dirty || !panel.value.save) return
  const target = destination.value
  saving.value = true
  try {
    if (await panel.value.save() && target) go(target)
  } finally {
    saving.value = false
  }
}
/** Esc 依次取消待执行的导航、退出详情、退出设置。 */
function escape() {
  if (destination.value) destination.value = null
  else request(panel.value?.title ? 'back' : 'close')
}
/** 新分类和详情从顶部开始阅读，键盘焦点移至标题。 */
watch([page, () => panel.value?.title], async () => {
  await nextTick()
  // 测试打开会主动聚焦项目选择器，保留表单自行设置的焦点。
  if (dialog.value?.querySelector('.set-scroll')?.contains(document.activeElement)) return
  dialog.value?.querySelector<HTMLElement>('.set-scroll')?.scrollTo(0, 0)
  dialog.value?.querySelector<HTMLElement>('h3')?.focus({ preventScroll: true })
})
// 手动恢复原值后，撤销已经失效的导航请求。
watch(() => panel.value?.dirty, dirty => { if (!dirty) destination.value = null })
onMounted(() => dialog.value?.showModal())
onBeforeUnmount(() => dialog.value?.close())
</script>

<template>
  <dialog ref="dialog" aria-labelledby="settings-title" @cancel.prevent="escape"
    @click.self="request('close')" @keydown.ctrl.,.prevent.stop="request('close')">
    <div class="settings-modal">
      <aside class="set-rail">
        <div class="set-rail-hd"><h2 id="settings-title">设置</h2></div>
        <button v-for="(item, key) in pages" :key="key" class="nav-item" :class="{ active: key === page }"
          :aria-current="key === page ? 'page' : undefined" @click="request(key)">
          <span class="nav-l"><component :is="item.icon" class="ic ic-sm" />{{ item.label }}</span>
        </button>
        <div class="set-rail-foot"><span>快捷键</span><kbd class="kbd">Ctrl ,</kbd></div>
      </aside>
      <section class="set-body">
        <header class="set-body-hd">
          <h3 tabindex="-1">
            <button v-if="panel?.title" class="btn ghost xs icon" aria-label="返回" @click="request('back')"><ArrowLeft class="ic ic-sm" /></button>
            {{ panel?.title || pages[page].label }}
          </h3>
          <button class="btn ghost xs icon" aria-label="关闭设置" title="关闭 (Esc)" @click="request('close')"><X class="ic ic-sm" /></button>
        </header>
        <div class="set-scroll">
          <!-- 通用设置即时生效，只有草稿表单需要挂载保存事件。 -->
          <GeneralSettings v-if="page === 'general'" ref="panel" />
          <component v-else :is="pages[page].component" ref="panel" @save="save" />
        </div>
        <div v-if="notice" class="settings-notice" :class="{ error: notice.error }" role="status">
          <span>{{ notice.text }}</span>
          <button class="btn ghost xs icon" aria-label="关闭通知" @click="notice = null"><X class="ic ic-xs" /></button>
        </div>
        <div v-if="panel?.dirty" class="set-dirty-bar" role="status">
          <span>{{ page === 'sources' ? '扫描规则' : '工具配置' }}有未保存修改</span>
          <div class="s-actions">
            <button v-if="destination" class="btn ghost xs" :disabled="busy" @click="destination = null">继续编辑</button>
            <button class="btn xs" :disabled="busy" @click="go(destination ?? 'back')">{{ discardText }}</button>
            <button class="btn primary xs" :disabled="!canSave" @click="save">{{ page === 'sources' ? '保存规则' : '保存配置' }}</button>
          </div>
        </div>
      </section>
    </div>
  </dialog>
</template>

<style scoped>
/* 原生顶层对话框沿用 v5 遮罩与圆角，避免被底层工作区的 overflow 裁切。 */
dialog { padding:0; margin:auto; border:none; background:transparent; color:var(--ink); overflow:visible; }
dialog::backdrop { background:rgba(15,23,42,.22); backdrop-filter:blur(2px); }
.set-rail { min-height:0; overflow:auto; }
.set-body-hd h3 { outline:none; }
.set-scroll { display:block; }
.set-scroll > :deep(* + *) { margin-top:14px; }
.set-dirty-bar,.settings-notice { flex-wrap:wrap; }
.settings-notice { display:flex; align-items:center; justify-content:space-between; gap:6px; padding:4px 14px; background:var(--soft); font-size:12px; }
.settings-notice span { flex:1; min-width:0; overflow-wrap:anywhere; max-height:64px; overflow:auto; }
.settings-notice.error { color:var(--danger-ink); background:var(--danger-bg); }
/* 三个分类共用紧凑表单和行内操作，保持相同的高度、焦点环及长路径截断。 */
.settings-modal :deep(.s-actions),.settings-modal :deep(.s-heading) { display:flex; align-items:center; gap:6px; }
.settings-modal :deep(.s-heading) { justify-content:space-between; margin-bottom:5px; }
.settings-modal :deep(.s-heading .set-title) { margin-bottom:0; }
.settings-modal :deep(.s-actions) { flex:none; flex-wrap:wrap; }
.settings-modal :deep(.s-form) { display:grid; grid-template-columns:repeat(2,minmax(0,1fr)); gap:12px; font-size:12px; }
.settings-modal :deep(.s-form label) { min-width:0; }
.settings-modal :deep(.s-full) { grid-column:1 / -1; }
.settings-modal :deep(.s-hint) { font-size:11.5px; color:var(--ink-2); overflow-wrap:anywhere; }
.settings-modal :deep(.s-control) { width:100%; min-width:0; display:block; margin:4px 0; background:var(--input-bg); border-radius:var(--r-ctl); padding:5px 8px; min-height:28px; }
.settings-modal :deep(.s-control:focus) { outline:1px solid var(--focus); outline-offset:0; }
.settings-modal :deep(.set-meta) { text-align:left; }
.settings-modal :deep(.set-meta > span) { white-space:nowrap; }
.settings-modal :deep(.set-meta strong) { overflow-wrap:anywhere; }
.settings-modal :deep(.set-row .mini-select) { max-width:48%; }
.settings-modal :deep(.set-row > .btn) { flex:none; }
.settings-modal :deep(.s-button:hover) { text-decoration:underline; }
@media (min-width:641px) and (max-width:740px) {
  .settings-modal { grid-template-columns:120px minmax(0,1fr); }
}
@media (max-width:640px) {
  .settings-modal { grid-template-rows:auto minmax(0,1fr); }
  .set-rail .nav-item { flex:none; width:auto; }
}
@media (max-width:740px) {
  .settings-modal :deep(.set-row) { flex-wrap:wrap; gap:6px; }
}
</style>
