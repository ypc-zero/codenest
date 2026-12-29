<script setup lang="ts">
import { projectName } from '@/lib/projects'
import { computed, nextTick, ref } from 'vue'
import { ArrowDown, ArrowUp, FolderOpen, Play, Plus, Star, Trash2 } from '@lucide/vue'
import { act, choosePath, clone, data, launch, pending } from '@/composables/useWorkspace'
import type { Tool } from '@/lib/types'

/** 工具表单草稿、原始快照和显式选择的测试项目。 */
const draft = ref<Tool | null>(null), baseline = ref<Tool | null>(null), testProject = ref('')
const dirty = computed(() => JSON.stringify(draft.value) !== JSON.stringify(baseline.value))
/** 默认工具类别与快照字段配对，避免在模板重复拼装配置。 */
const defaults = [
  { key: 'editorId', kind: 'editor', label: '默认编辑器', hint: '双击或 Enter 启动' },
  { key: 'terminalId', kind: 'terminal', label: '默认终端', hint: 'Alt+Enter 或行尾终端按钮启动' },
] as const
const kinds = { editor: '编辑器', terminal: '终端', other: '其他程序' } as const
const form = ref<HTMLFormElement>()
const testSelect = ref<HTMLSelectElement>()
const removing = ref<Tool | null>(null)
const title = computed(() => removing.value ? '删除工具配置' : draft.value ? '编辑打开方式' : '')
defineEmits<{ save: []; back: [] }>()
/** 取消测试选择及所有未提交的草稿，不会修改工具本身。 */
function back() {
  draft.value = baseline.value = removing.value = null
  testProject.value = ''
}
/** 测试也需要明确选择项目，不替用户启动任意程序。 */
async function selectTool(tool: Tool, test = false) {
  draft.value = clone(tool)
  baseline.value = data.value.tools.some(t => t.id === tool.id) ? clone(tool) : null
  if (test) {
    await nextTick()
    testSelect.value?.focus()
  }
}
/** 自定义程序未填写路径前保持停用。 */
function addTool() { void selectTool({ id: crypto.randomUUID(), name: '自定义工具', kind: 'editor', program: '', args: ['{project_path}'], cwd: '{project_path}', enabled: false, favorite: false }) }
/** 原生选择器仅接受可执行文件。 */
async function chooseProgram() { const path = await choosePath(false); if (path && draft.value) { draft.value.program = path; draft.value.enabled = true } }
/** 保存成功才更新基线，测试按钮始终运行已保存配置。 */
async function saveTool() {
  if (!draft.value || pending.value || !form.value?.reportValidity()) return false
  const tool = clone(draft.value)
  if (!await act({ type: 'save_tool', tool }, '打开方式已保存')) return false
  baseline.value = tool
  return true
}
/** 列表快捷开关保存后只同步对应的草稿字段，其余未保存输入继续保留。 */
async function setToolFlag(tool: Tool, field: 'enabled' | 'favorite', value: boolean) {
  if (pending.value) return
  if (await act({ type: 'save_tool', tool: { ...clone(tool), [field]: value } })
      && draft.value?.id === tool.id && baseline.value?.id === tool.id) {
    draft.value[field] = value
    baseline.value[field] = value
  }
}
/** 更新全局默认工具。 */
function setDefault(kind: 'editorId' | 'terminalId', event: Event) { const value = (event.target as HTMLSelectElement).value || null; void act({ type: 'save_settings', settings: { ...clone(data.value.settings), [kind]: value } }) }
/** 删除时同步清理默认引用，不卸载外部程序。 */
async function removeTool() {
  if (removing.value && !pending.value && await act({ type: 'remove_tool', id: removing.value.id }, '工具配置已删除')) back()
}
/** 用户显式点击才启动，不由保存或导入触发。 */
function testOpen() { const project = data.value.projects.find(p => p.id === testProject.value); const tool = data.value.tools.find(t => t.id === draft.value?.id); if (project && tool) void launch(project, tool) }
defineExpose({ title, back, dirty, save: saveTool })
</script>

<template>
  <template v-if="removing">
    <p class="set-subview-banner">删除「{{ removing.name }}」配置后，项目将恢复继承全局设置，使用该工具的全局默认项会清空。不会卸载程序。</p>
    <div class="s-actions justify-end"><button class="btn ghost xs" @click="back">取消</button>
      <button class="btn danger xs" :disabled="pending > 0" @click="removeTool">删除配置</button>
    </div>
  </template>
  <form v-else-if="draft" ref="form" @submit.prevent="$emit('save')">
    <fieldset class="s-form" :disabled="pending > 0">
      <label>显示名称<input v-model="draft.name" class="s-control" required maxlength="40" /></label>
      <label>类型<select v-model="draft.kind" class="s-control">
        <option v-for="(label, value) in kinds" :key="value" :value="value">{{ label }}</option>
      </select></label>
      <div class="s-full">
        <label for="tool-path">程序路径</label>
        <div class="arg-row">
          <input id="tool-path" v-model="draft.program" :required="draft.enabled" class="s-control mono" placeholder="可执行文件路径或 PATH 中的程序名" />
          <button type="button" class="btn icon" aria-label="选择可执行程序" @click="chooseProgram"><FolderOpen class="ic ic-sm" /></button>
        </div>
      </div>
      <div class="s-full">
        <div class="s-heading">启动参数
          <button type="button" class="btn xs" @click="draft.args.push('')"><Plus class="ic ic-xs" />添加参数</button>
        </div>
        <div v-for="(_, index) in draft.args" :key="index" class="arg-row">
          <span class="tag">{{ index + 1 }}</span>
          <input v-model="draft.args[index]" class="s-control mono" :aria-label="'参数 ' + (index + 1)" />
          <button type="button" class="btn ghost icon" :aria-label="'移除参数 ' + (index + 1)" @click="draft.args.splice(index, 1)"><Trash2 class="ic ic-xs" /></button>
        </div>
      </div>
      <label class="s-full">工作目录<input v-model="draft.cwd" class="s-control mono" required />
        <small class="s-hint">可用变量　{project_path}　{project_name}　{project_alias}</small>
      </label>
      <div class="s-actions s-full">
        <label><input v-model="draft.enabled" type="checkbox" /> 启用工具</label>
        <label><input v-model="draft.favorite" type="checkbox" /> 常用快捷打开</label>
      </div>
      <div class="arg-row s-full">
        <select ref="testSelect" v-model="testProject" class="s-control" aria-label="测试项目">
          <option value="">选择测试项目</option>
          <option v-for="p in data.projects.filter(p => p.available)" :key="p.id" :value="p.id">{{ projectName(p) }}</option>
        </select>
        <button type="button" class="btn xs" :disabled="!testProject || dirty || !draft.enabled" @click="testOpen"><Play class="ic ic-xs" />测试打开</button>
      </div>
      <p class="s-hint s-full">保存后才可测试。只有点击「测试打开」才会启动已保存的程序。</p>
      <button type="submit" hidden />
    </fieldset>
  </form>
  <template v-else>
    <section>
      <h4 class="set-title">全局默认</h4>
      <div class="set-card">
        <div v-for="item in defaults" :key="item.key" class="set-row">
          <div class="set-meta"><strong>{{ item.label }}</strong><span>{{ item.hint }}</span></div>
          <select class="mini-select" :value="data.settings[item.key] ?? ''" :aria-label="item.label" :disabled="pending > 0" @change="setDefault(item.key, $event)">
            <option value="">未设置</option>
            <option v-for="t in data.tools.filter(t => t.kind === item.kind && t.enabled)" :key="t.id" :value="t.id">{{ t.name }}</option>
          </select>
        </div>
      </div>
    </section>
    <section>
      <div class="s-heading">
        <h4 class="set-title">工具清单</h4>
        <button class="btn primary xs" :disabled="pending > 0" @click="addTool"><Plus class="ic ic-xs" />添加工具</button>
      </div>
      <div class="set-card">
        <div v-for="(tool, index) in data.tools" :key="tool.id" class="set-row">
          <button class="set-meta s-button" :disabled="pending > 0" :title="'编辑 ' + tool.name" @click="selectTool(tool)">
            <strong>{{ tool.name }} <small class="tag">{{ kinds[tool.kind] }}</small></strong>
            <span class="mono" :title="tool.program">{{ tool.program || '未配置' }} {{ tool.args.join(' ') }}</span>
          </button>
          <fieldset class="s-actions" :disabled="pending > 0">
            <button class="btn ghost xs" :disabled="!tool.enabled" @click="selectTool(tool, true)">测试</button>
            <button class="btn ghost xs icon" :aria-label="tool.name + ' 常用'" :aria-pressed="tool.favorite" title="常用" @click="setToolFlag(tool, 'favorite', !tool.favorite)">
              <Star class="ic ic-sm" :class="{ marked: tool.favorite }" />
            </button>
            <button class="btn ghost xs icon" :disabled="!index" :aria-label="'上移 ' + tool.name" title="上移" @click="act({ type: 'move_tool', id: tool.id, direction: -1 }, '')"><ArrowUp class="ic ic-xs" /></button>
            <button class="btn ghost xs icon" :disabled="index === data.tools.length - 1" :aria-label="'下移 ' + tool.name" title="下移" @click="act({ type: 'move_tool', id: tool.id, direction: 1 }, '')"><ArrowDown class="ic ic-xs" /></button>
            <button class="btn ghost xs icon" :aria-label="'删除 ' + tool.name" title="删除配置" @click="removing = tool"><Trash2 class="ic ic-xs" /></button>
            <button class="switch" role="switch" :disabled="!tool.program" :aria-checked="tool.enabled" :aria-label="'启用 ' + tool.name" @click="setToolFlag(tool, 'enabled', !tool.enabled)" />
          </fieldset>
        </div>
      </div>
    </section>
  </template>
</template>

<style scoped>
.marked { color:var(--star); fill:currentColor; }
.arg-row { display:flex; align-items:center; gap:6px; }
.arg-row .btn { flex:none; }
</style>
