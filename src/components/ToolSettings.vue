<script setup lang="ts">
import { computed, ref } from 'vue'
import { ArrowDown, ArrowUp, Code, FolderOpen, Info, Play, Plus, Star, Terminal, Trash2 } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { act, choosePath, clone, data, launch, pending } from '@/composables/useWorkspace'
import { ask } from '@/composables/useDialog'
import type { Tool } from '@/lib/types'

/** 工具表单草稿、原始快照和显式选择的测试项目。 */
const draft = ref<Tool | null>(null), baseline = ref(''), testProject = ref('')
const dirty = computed(() => draft.value && JSON.stringify(draft.value) !== baseline.value)
/** 退出或切换前保护草稿。 */
async function canLeave() { return !dirty.value || Boolean(await ask({ title: '放弃未保存的配置？', description: '当前修改尚未保存。', confirm: '放弃修改' })) }
defineExpose({ canLeave })
/** 切换到独立工具草稿。 */
async function selectTool(tool: Tool) { if (await canLeave()) { draft.value = clone(tool); baseline.value = JSON.stringify(tool) } }
/** 自定义程序未填写路径前保持停用。 */
function addTool() { void selectTool({ id: crypto.randomUUID(), name: '自定义工具', kind: 'editor', program: '', args: ['{project_path}'], cwd: '{project_path}', enabled: false, favorite: false }) }
/** 原生选择器仅接受可执行文件。 */
async function chooseProgram() { const path = await choosePath(false); if (path && draft.value) { draft.value.program = path; draft.value.enabled = true } }
/** 保存成功才更新基线，测试按钮始终运行已保存配置。 */
async function saveTool() { if (draft.value && await act({ type: 'save_tool', tool: clone(draft.value) }, '打开方式已保存')) baseline.value = JSON.stringify(draft.value) }
/** 更新全局默认工具。 */
function setDefault(kind: 'editorId' | 'terminalId', event: Event) { const value = (event.target as HTMLSelectElement).value || null; void act({ type: 'save_settings', settings: { ...clone(data.value.settings), [kind]: value } }) }
/** 删除时同步清理默认引用，不卸载外部程序。 */
async function removeTool(tool: Tool) {
  if (await ask({ title: `删除“${tool.name}”？`, description: '项目对该工具的覆盖会恢复继承；引用它的全局默认项将清空。不会卸载程序。', confirm: '删除配置', danger: true })) {
    if (await act({ type: 'remove_tool', id: tool.id }, '工具配置已删除') && draft.value?.id === tool.id) draft.value = null
  }
}
/** 用户显式点击才启动，不由保存或导入触发。 */
function testOpen() { const project = data.value.projects.find(p => p.id === testProject.value); const tool = data.value.tools.find(t => t.id === draft.value?.id); if (project && tool) void launch(project, tool) }
/** 取消时也保护未保存的草稿。 */
async function cancelEdit() { if (await canLeave()) draft.value = null }
</script>

<template>
  <section class="settings-page">
    <header class="page-heading"><div><h1>打开方式</h1><p>配置编辑器、终端与自定义程序</p></div><Button @click="addTool"><Plus class="icon" />添加工具</Button></header>
    <div class="form-grid mb-6"><label class="field">默认编辑器<select :value="data.settings.editorId ?? ''" @change="setDefault('editorId', $event)"><option value="">未设置</option><option v-for="t in data.tools.filter(t => t.kind === 'editor' && t.enabled)" :key="t.id" :value="t.id">{{ t.name }}</option></select></label><label class="field">默认终端<select :value="data.settings.terminalId ?? ''" @change="setDefault('terminalId', $event)"><option value="">未设置</option><option v-for="t in data.tools.filter(t => t.kind === 'terminal' && t.enabled)" :key="t.id" :value="t.id">{{ t.name }}</option></select></label></div>
    <div class="tool-layout">
      <div class="panel tool-list"><div class="tool-list-header"><span>工具</span><span>常用 / 启用 / 排序</span></div><div v-for="tool in data.tools" :key="tool.id" class="tool-row" :class="{ active: draft?.id === tool.id }"><button class="tool-select" @click="selectTool(tool)"><Terminal v-if="tool.kind === 'terminal'" :size="23" /><Code v-else :size="23" /><span><strong>{{ tool.name }}</strong><small>{{ !tool.program ? '未配置' : tool.kind === 'editor' ? '编辑器' : tool.kind === 'terminal' ? '终端' : '其他程序' }}</small></span></button><div class="tool-controls"><button class="icon-button" :class="{ 'text-primary': tool.favorite }" :aria-label="`${tool.name} 常用`" @click="act({ type: 'save_tool', tool: { ...clone(tool), favorite: !tool.favorite } })"><Star class="icon" :fill="tool.favorite ? 'currentColor' : 'none'" /></button><Switch :model-value="tool.enabled" :disabled="!tool.program || pending > 0" :aria-label="`启用 ${tool.name}`" @update:model-value="act({ type: 'save_tool', tool: { ...clone(tool), enabled: $event } })" /><button class="icon-button" :aria-label="`上移 ${tool.name}`" @click="act({ type: 'move_tool', id: tool.id, direction: -1 }, '')"><ArrowUp class="icon" /></button><button class="icon-button" :aria-label="`下移 ${tool.name}`" @click="act({ type: 'move_tool', id: tool.id, direction: 1 }, '')"><ArrowDown class="icon" /></button></div></div></div>
      <form v-if="draft" class="panel tool-form" @submit.prevent="saveTool"><div class="flex justify-between items-center mb-5"><h2 class="section-title !mb-0">编辑打开方式</h2><button v-if="data.tools.some(t => t.id === draft?.id)" type="button" class="icon-button" aria-label="删除工具配置" @click="removeTool(draft)"><Trash2 class="icon" /></button></div>
        <div class="form-grid"><label class="field">显示名称<input v-model="draft.name" required maxlength="40" /></label><label class="field">类型<select v-model="draft.kind"><option value="editor">编辑器</option><option value="terminal">终端</option><option value="other">其他程序</option></select></label><label class="field full">程序路径<div class="path-input"><input v-model="draft.program" placeholder="可执行文件路径或 PATH 中的程序名" /><Button type="button" variant="outline" size="icon" aria-label="选择可执行程序" @click="chooseProgram"><FolderOpen class="icon" /></Button></div></label>
          <div class="field full"><span>启动参数</span><div v-for="(_, index) in draft.args" :key="index" class="arg-row"><span class="tag">{{ index + 1 }}</span><input v-model="draft.args[index]" :aria-label="`参数 ${index + 1}`" /><button type="button" class="icon-button" :aria-label="`移除参数 ${index + 1}`" @click="draft.args.splice(index, 1)"><Trash2 class="icon" /></button></div><Button type="button" class="w-fit" variant="outline" size="sm" @click="draft.args.push('')"><Plus class="icon" />添加参数</Button></div>
          <label class="field full">工作目录<input v-model="draft.cwd" required /><small>可用变量：{project_path}　{project_name}　{project_alias}</small></label>
          <div class="full actions"><Switch id="tool-enabled" v-model="draft.enabled" /><label for="tool-enabled">启用工具</label><Switch id="tool-favorite" v-model="draft.favorite" /><label for="tool-favorite">常用快捷打开</label></div>
          <div class="full test-area"><label class="field">测试项目<select v-model="testProject"><option value="">请选择一个项目</option><option v-for="p in data.projects.filter(p => p.available)" :key="p.id" :value="p.id">{{ p.alias || p.name }}</option></select></label><Button type="button" variant="outline" :disabled="!testProject || Boolean(dirty) || !draft.enabled || !data.tools.some(t => t.id === draft?.id)" :title="dirty ? '请先保存配置再测试' : '启动已保存的工具'" @click="testOpen"><Play class="icon" />测试打开</Button></div>
        </div><div class="muted text-xs flex items-center gap-2 mt-4"><Info class="icon" />仅在点击测试时启动程序；修改后需先保存。</div><div class="form-footer"><Button type="button" variant="outline" @click="cancelEdit">取消</Button><Button type="submit" :disabled="pending > 0">保存配置</Button></div>
      </form>
      <div v-else class="panel empty"><Code :size="36" class="mx-auto" /><h2>为每个项目选择顺手的工具</h2><p>选择左侧工具编辑配置，或添加其他 IDE 与终端。</p><Button variant="outline" @click="addTool">添加自定义工具</Button></div>
    </div>
  </section>
</template>

<style scoped>
.tool-layout { display:grid; grid-template-columns:minmax(310px,.9fr) minmax(390px,1.3fr); gap:18px; align-items:start; }.tool-list { overflow:hidden; }.tool-list-header { display:flex; justify-content:space-between; padding:14px 18px; background:var(--muted); color:var(--muted-foreground); font-size:12px; }.tool-row { display:flex; gap:8px; padding:17px 12px; align-items:center; border-top:1px solid var(--border); }.tool-row.active { background:var(--accent); }.tool-select { display:flex; align-items:center; gap:12px; flex:1; text-align:left; min-width:0; }.tool-select>svg { color:var(--primary); }.tool-select span { display:flex; flex-direction:column; gap:5px; min-width:0; }.tool-select strong { font-weight:500; font-size:13px; overflow:hidden; text-overflow:ellipsis; }.tool-select small { color:var(--muted-foreground); font-size:12px; }.tool-controls { display:flex; align-items:center; gap:3px; }.tool-controls button { width:26px; }.tool-form { padding:24px; }.path-input,.arg-row { display:flex; align-items:center; gap:8px; margin-top:6px; }.path-input input,.arg-row input { flex:1; }.test-area { display:flex; gap:12px; align-items:flex-end; border-top:1px solid var(--border); padding-top:18px; }.test-area label { flex:1; }
@media(max-width:1200px) { .tool-layout { grid-template-columns:280px minmax(330px,1fr); gap:12px; }.tool-row { flex-wrap:wrap; }.tool-controls { margin-left:auto; }.tool-form { padding:18px; } }
</style>
