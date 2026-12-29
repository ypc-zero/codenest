<script setup lang="ts">
import { computed, ref } from 'vue'
import { FolderOpen, Plus, RefreshCw, Trash2 } from '@lucide/vue'
import { act, choosePath, clone, data, lastScan, pending, scanBusy, startScan } from '@/composables/useWorkspace'
import type { Source } from '@/lib/types'
import ScanStatus from './ScanStatus.vue'

/** 来源表单独立草稿，不直接修改共享快照。 */
const draft = ref<Source | null>(null)
/** 原始值用于离开确认。 */
const baseline = ref<Source | null>(null)
/** 逗号分隔排除名称。 */
const exclusions = ref('')
/** 忽略列表所属来源。 */
const ignoredId = ref<string | null>(null)
const ignoredSource = computed(() => data.value.sources.find(s => s.id === ignoredId.value))
/** 只读的扫描结果直接跟随已提交快照，不会重置正在编辑的规则。 */
const savedSource = computed(() => data.value.sources.find(s => s.id === draft.value?.id))
const dirty = computed(() => Boolean(draft.value && (JSON.stringify(draft.value) !== JSON.stringify(baseline.value) || exclusions.value !== draft.value.excludes.join(', '))))
/** 行内修改深度与完整编辑页共享一份草稿。 */
const editing = ref(false)
const form = ref<HTMLFormElement>()
const removing = ref<Source | null>(null)
const removeProjects = ref(false)
/** 保持来源规则与扫描互斥，直到终态清单和工作区保存都已完成。 */
const busy = computed(() => scanBusy.value || pending.value > 0)
const title = computed(() => ignoredId.value ? '已忽略目录' : removing.value ? '移除来源' : editing.value ? '扫描规则' : '')
defineEmits<{ save: []; back: [] }>()
/** 关闭详情或丢弃待保存的单行修改。 */
function back() {
  editing.value = removeProjects.value = false
  ignoredId.value = null
  removing.value = null
  draft.value = baseline.value = null
}
/** 新来源尚未入库，即使未改动默认字段也要显示保存入口。 */
function selectSource(source: Source, full = true) {
  if (!dirty.value) {
    draft.value = clone(source)
    baseline.value = data.value.sources.some(s => s.id === source.id) ? clone(source) : null
    exclusions.value = source.excludes.join(', ')
  }
  editing.value = full
}
/** 将深度修改留在当前列表，用户可以继续展开同一条规则编辑。 */
function changeDepth(source: Source, event: Event) {
  selectSource(source, false)
  if (draft.value) draft.value.depth = Number((event.target as HTMLSelectElement).value)
}
/** 列表启停只同步启用字段，保留表单内其他未保存的规则。 */
async function setSourceEnabled(source: Source, enabled: boolean) {
  if (busy.value) return
  if (await act({ type: 'save_source', source: { ...clone(source), enabled } }, enabled ? '来源已启用' : '来源已停用')
      && draft.value?.id === source.id && baseline.value?.id === source.id) {
    draft.value.enabled = enabled
    baseline.value.enabled = enabled
  }
}
/** 原生选择目录，保存时才开始导入。 */
async function addSource() {
  const path = await choosePath(); if (!path) return
  selectSource({ id: crypto.randomUUID(), name: path.split(/[\\/]/).filter(Boolean).at(-1) || '项目来源', path, enabled: true, depth: 1, excludes: ['.git', 'node_modules', 'target', 'dist', 'build', '.venv', 'venv'], skipHidden: true, groupId: null, ignored: [], lastScan: 0, error: '' })
}
/** 保存规则成功后，首次来源自动扫描。 */
async function saveSource() {
  if (!draft.value || busy.value || (form.value && !form.value.reportValidity())) return false
  const next = clone(draft.value); next.excludes = [...new Set(exclusions.value.split(/[,，\n]/).map(s => s.trim()).filter(Boolean))]
  const isNew = !data.value.sources.some(s => s.id === next.id)
  if (await act({ type: 'save_source', source: next }, '来源规则已保存')) {
    const saved = data.value.sources.find(s => s.id === next.id)!
    if (draft.value?.id === saved.id) {
      draft.value = clone(saved); baseline.value = clone(saved); exclusions.value = saved.excludes.join(', ')
    }
    if (isNew && saved.enabled) await startScan(saved.id)
    return true
  }
  return false
}
/** 在同一窗格明确确认是否连同独占记录移除，默认只移除来源。 */
async function removeSource() {
  if (removing.value && !busy.value && await act({
    type: 'remove_source', id: removing.value.id, remove_projects: removeProjects.value,
  }, '来源已移除')) back()
}
defineExpose({ title, back, dirty, save: saveSource })
</script>

<template>
  <!-- 新目录保存后会自动扫描，详情页也必须能取消。摘要仅在来源列表展示。 -->
  <ScanStatus v-if="scanBusy || (lastScan && !title)" placement="settings" />
  <template v-if="ignoredSource">
    <p class="s-hint">恢复后，下次扫描「{{ ignoredSource.name }}」会重新导入这些目录。</p>
    <div v-if="ignoredSource.ignored.length" class="set-card">
      <div v-for="path in ignoredSource.ignored" :key="path" class="set-row">
        <div class="set-meta"><strong>{{ path.split(/[\\/]/).at(-1) }}</strong><span class="mono" :title="path">{{ path }}</span></div>
        <button class="btn xs" :disabled="busy" @click="act({ type: 'restore_ignored', id: ignoredSource.id, path }, '忽略项已恢复')">恢复</button>
      </div>
    </div>
    <div v-else class="empty-state"><FolderOpen class="ic" /><h3>没有忽略的项目</h3><button class="btn xs" @click="back">返回来源</button></div>
  </template>
  <template v-else-if="removing">
    <p class="set-subview-banner">将停止扫描「{{ removing.name }}」。磁盘文件不会删除。</p>
    <label class="s-actions"><input v-model="removeProjects" type="checkbox" />同时移除仅属于此来源且未手动添加的项目记录</label>
    <div class="s-actions justify-end">
      <button class="btn ghost xs" @click="back">取消</button>
      <button class="btn danger xs" :disabled="busy" @click="removeSource">确认移除来源</button>
    </div>
  </template>
  <form v-else-if="draft && editing" ref="form" @submit.prevent="$emit('save')">
    <fieldset class="s-form" :disabled="pending > 0">
      <label>来源名称<input v-model="draft.name" class="s-control" required maxlength="80" /></label>
      <label>默认分组<select v-model="draft.groupId" class="s-control">
        <option :value="null">未分组</option><option v-for="g in data.groups" :key="g.id" :value="g.id">{{ g.name }}</option>
      </select></label>
      <label class="s-full">目录路径<input v-model="draft.path" class="s-control mono" required />
        <small class="s-hint">更改路径不会移动磁盘文件，原项目记录仍会保留。</small>
      </label>
      <label>扫描深度<select v-model.number="draft.depth" class="s-control">
        <option v-for="depth in 5" :key="depth" :value="depth">{{ depth === 1 ? '仅直接子目录' : depth + ' 层目录' }}</option>
      </select><small v-if="draft.depth > 1" class="s-hint">更深扫描也会导入子模块及普通目录。</small></label>
      <div class="s-actions">
        <label><input v-model="draft.enabled" type="checkbox" /> 启用来源</label>
        <label><input v-model="draft.skipHidden" type="checkbox" /> 跳过隐藏目录</label>
      </div>
      <label class="s-full">排除目录<input v-model="exclusions" class="s-control mono" placeholder=".git, node_modules, target" />
        <small class="s-hint">按名称匹配，多个名称用逗号分隔。重新扫描会保留别名、说明和分组。</small>
      </label>
      <p v-if="savedSource?.error" class="s-full set-subview-banner">{{ savedSource.error }}</p>
      <button type="submit" hidden />
    </fieldset>
  </form>
  <template v-else>
    <section>
      <div class="s-heading">
        <h4 class="set-title">扫描来源目录</h4>
        <div class="s-actions">
          <button class="btn xs" :disabled="busy || dirty" @click="startScan()"><RefreshCw class="ic ic-xs" />全部刷新</button>
          <button class="btn xs primary" :disabled="busy || dirty" @click="addSource"><Plus class="ic ic-xs" />添加目录</button>
        </div>
      </div>
      <div v-if="data.sources.length" class="set-card">
        <div v-for="s in data.sources" :key="s.id" class="set-row">
          <div class="set-meta">
            <div class="source-name">
              <button class="s-button" :disabled="pending > 0 || (dirty && draft?.id !== s.id)" :title="'编辑规则 · ' + s.name" @click="selectSource(s)">{{ s.name }}</button>
              <span class="tag">深度</span>
              <select class="mini-select" :aria-label="s.name + ' 扫描深度'" :value="draft?.id === s.id ? draft.depth : s.depth"
                :disabled="busy || (dirty && draft?.id !== s.id)" @change="changeDepth(s, $event)">
                <option v-for="depth in 5" :key="depth" :value="depth">{{ depth }} 层</option>
              </select>
            </div>
            <!-- 名称和路径可省略显示，扫描深度与上次成功时间要始终能读到。 -->
            <div class="source-path">
              <span class="mono" :title="s.path">{{ s.path }}</span>
              <span class="scan-time" title="最近成功扫描时间">{{ s.lastScan ? new Date(s.lastScan).toLocaleString('zh-CN') : '暂无完成记录' }}</span>
            </div>
            <span v-if="s.error" class="source-error" :title="s.error">{{ s.error }}</span>
          </div>
          <div class="s-actions">
            <button class="btn xs" :disabled="dirty" @click="ignoredId = s.id">管理忽略{{ s.ignored.length ? ' ' + s.ignored.length : '' }}</button>
            <button class="btn ghost xs" :disabled="pending > 0 || (dirty && draft?.id !== s.id)" @click="selectSource(s)">编辑</button>
            <button class="btn ghost xs icon" :disabled="busy || dirty || !s.enabled" :aria-label="'扫描 ' + s.name" title="扫描" @click="startScan(s.id)"><RefreshCw class="ic ic-xs" /></button>
            <button class="btn ghost xs icon" :disabled="busy || dirty" :aria-label="'移除来源 ' + s.name" title="移除来源" @click="removing = s"><Trash2 class="ic ic-xs" /></button>
            <button class="switch" role="switch" :aria-label="s.name + ' 启用扫描'" :aria-checked="s.enabled" :disabled="busy" @click="setSourceEnabled(s, !s.enabled)" />
          </div>
        </div>
      </div>
      <div v-else class="empty-state"><FolderOpen class="ic" /><h3>还没有项目来源</h3><p>添加常用代码目录，一次导入多个项目。</p></div>
    </section>
    <section>
      <h4 class="set-title">扫描安全规则</h4>
      <div class="set-card">
        <div class="set-row"><div class="set-meta"><strong>新来源默认跳过隐藏目录与产物</strong><span>.git、node_modules、target、dist、build、.venv、venv</span></div></div>
        <div class="set-row"><div class="set-meta"><strong>不递归符号链接与目录联接</strong><span>防止循环扫描和跨目录导入。</span></div></div>
      </div>
    </section>
  </template>
</template>

<style scoped>
/* 键盘向上导航时为正在扫描的吸顶行预留位置，避免焦点被取消入口遮住。 */
.scan-settings:not(.scan-summary) ~ * :is(button, input, select) { scroll-margin-top:68px; }
.source-name { display:flex; align-items:center; gap:6px; }
.source-name button { min-width:0; white-space:nowrap; text-overflow:ellipsis; overflow:hidden; font-weight:550; font-size:12.2px; }
/* 长中文名称曾把深度值压缩到只剩箭头，优先为操作控件和完成时间留出空间。 */
.source-name :is(.tag, .mini-select), .source-path .scan-time { flex:none; }
.source-name .mini-select { padding:0 5px; height:20px; font-size:11px; }
.source-path { display:flex; align-items:baseline; gap:8px; white-space:nowrap; }
.source-path .mono { min-width:0; }
.source-path .scan-time { font-variant-numeric:tabular-nums; }
.source-path .scan-time::before { content:'·'; margin-right:8px; }
.set-meta .source-error { color:var(--danger-ink); }
@media (max-width:840px) {
  .source-path { flex-wrap:wrap; gap:0 8px; }
  .source-path .scan-time::before { content:none; }
}
</style>
