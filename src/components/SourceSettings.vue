<script setup lang="ts">
import { computed, ref } from 'vue'
import { FolderOpen, Info, Plus, RefreshCw, Trash2 } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { act, choosePath, clone, data, pending, scan, startScan } from '@/composables/useWorkspace'
import { ask } from '@/composables/useDialog'
import type { Source } from '@/lib/types'

/** 来源表单独立草稿，不直接修改共享快照。 */
const draft = ref<Source | null>(null)
/** 原始值用于离开确认。 */
const baseline = ref('')
/** 逗号分隔排除名称。 */
const exclusions = ref('')
/** 忽略列表所属来源。 */
const ignoredId = ref<string | null>(null)
const ignoredSource = computed(() => data.value.sources.find(s => s.id === ignoredId.value))
const dirty = computed(() => draft.value && (JSON.stringify(draft.value) !== baseline.value || exclusions.value !== draft.value.excludes.join(', ')))

/** 导航前保护未保存规则。 */
async function canLeave() { return !dirty.value || Boolean(await ask({ title: '放弃未保存的规则？', description: '当前修改尚未保存。', confirm: '放弃修改' })) }
defineExpose({ canLeave })
/** 加载来源到表单。 */
async function selectSource(source: Source) { if (!await canLeave()) return; draft.value = clone(source); baseline.value = JSON.stringify(source); exclusions.value = source.excludes.join(', ') }
/** 原生选择目录，保存时才开始导入。 */
async function addSource() {
  const path = await choosePath(); if (!path) return
  await selectSource({ id: crypto.randomUUID(), name: path.split(/[\\/]/).filter(Boolean).at(-1) || '项目来源', path, enabled: true, depth: 1, excludes: ['.git', 'node_modules', 'target', 'dist', 'build', '.venv', 'venv'], skipHidden: true, groupId: null, ignored: [], lastScan: 0, error: '' })
}
/** 保存规则成功后，首次来源自动扫描。 */
async function saveSource() {
  if (!draft.value) return
  const next = clone(draft.value); next.excludes = [...new Set(exclusions.value.split(/[,，\n]/).map(s => s.trim()).filter(Boolean))]
  const isNew = !data.value.sources.some(s => s.id === next.id)
  if (await act({ type: 'save_source', source: next }, '来源规则已保存')) {
    const saved = data.value.sources.find(s => s.id === next.id)!
    draft.value = clone(saved); baseline.value = JSON.stringify(saved); exclusions.value = saved.excludes.join(', ')
    if (isNew && saved.enabled) await startScan(saved.id)
  }
}
/** 移除来源时明确是否同时移除独占管理记录，始终保留真实文件。 */
async function removeSource(source: Source, removeProjects: boolean) {
  const description = removeProjects ? '同时移除仅属于此来源、且未手动添加的项目记录。磁盘文件不会删除。' : '已导入项目继续保留，只停止管理此来源。磁盘文件不会删除。'
  if (await ask({ title: `移除来源“${source.name}”？`, description, confirm: '移除来源', danger: true })) {
    if (await act({ type: 'remove_source', id: source.id, remove_projects: removeProjects }, '来源已移除') && draft.value?.id === source.id) draft.value = null
  }
}
/** 取消草稿时确认未保存内容。 */
async function cancelEdit() { if (await canLeave()) draft.value = null }
</script>

<template>
  <section class="settings-page">
    <header class="page-heading"><div><h1>项目来源</h1><p>选择目录，将其中的项目加载到工作台</p></div><Button :disabled="scan.running" @click="addSource"><Plus class="icon" />添加目录</Button></header>
    <div class="panel overflow-hidden">
      <div class="source-row source-head"><span>来源名称</span><span>目录路径</span><span>默认分组</span><span>状态</span><span>操作</span></div>
      <div v-for="source in data.sources" :key="source.id" class="source-row" :class="{ active: draft?.id === source.id }">
        <button class="source-name" @click="selectSource(source)"><FolderOpen class="icon" />{{ source.name }}</button><button class="source-path" :title="source.path" @click="selectSource(source)">{{ source.path }}</button><span>{{ data.groups.find(g => g.id === source.groupId)?.name || '未分组' }}</span>
        <div class="actions"><Switch :model-value="source.enabled" :disabled="scan.running || pending > 0" :aria-label="`${source.name} 启用扫描`" @update:model-value="act({ type: 'save_source', source: { ...clone(source), enabled: $event } }, $event ? '来源已启用' : '来源已停用')" /><span class="status-label">{{ source.enabled ? '已启用' : '已停用' }}</span></div>
        <div class="actions"><Button variant="ghost" size="sm" :disabled="!source.enabled || scan.running" @click="startScan(source.id)"><RefreshCw class="icon" /><span class="status-label">扫描</span></Button><button class="icon-button" :disabled="scan.running" :aria-label="`移除来源 ${source.name}`" @click="removeSource(source, false)"><Trash2 class="icon" /></button></div>
      </div>
      <div v-if="!data.sources.length" class="empty"><FolderOpen :size="36" class="mx-auto" /><h2>还没有项目来源</h2><p>添加常用代码目录，即可一次导入其中的多个项目。</p><Button variant="outline" @click="addSource">选择目录</Button></div>
    </div>
    <form v-if="draft" class="panel source-form" @submit.prevent="saveSource">
      <h2 class="section-title">扫描规则 · {{ draft.name }}</h2>
      <div class="form-grid">
        <label class="field">来源名称<input v-model="draft.name" required maxlength="80" /></label><label class="field">默认分组<select v-model="draft.groupId"><option :value="null">未分组</option><option v-for="g in data.groups" :key="g.id" :value="g.id">{{ g.name }}</option></select></label>
        <label class="field full">目录路径<input v-model="draft.path" required /><small>修改路径不会移动磁盘文件，旧项目记录仍保留。</small></label>
        <label class="field">扫描深度<select v-model.number="draft.depth"><option :value="1">仅直接子目录</option><option v-for="depth in [2, 3, 4, 5]" :key="depth" :value="depth">{{ depth }} 层目录</option></select><small>{{ draft.depth === 1 ? '每个直接子目录作为一个项目' : '更深扫描可能将子模块及普通目录一起导入' }}</small></label>
        <div class="field"><span>扫描开关</span><div class="actions mt-3"><Switch id="source-enabled" v-model="draft.enabled" /><label for="source-enabled">启用来源</label><Switch id="skip-hidden" v-model="draft.skipHidden" /><label for="skip-hidden">跳过隐藏目录</label></div></div>
        <label class="field full">排除目录<input v-model="exclusions" placeholder=".git, node_modules, target" /><small>按目录名称匹配，多个名称使用逗号分隔。默认不进入目录联接。</small></label>
        <div class="full ignored-row"><span>忽略的项目</span><span class="muted">{{ data.sources.find(s => s.id === draft?.id)?.ignored.length || 0 }} 个目录</span><Button type="button" size="sm" variant="outline" @click="ignoredId = draft.id">管理</Button></div>
      </div>
      <p v-if="draft.error" class="error mt-4">{{ draft.error }}</p>
      <div class="source-footer"><span class="muted flex items-center gap-2"><Info class="icon" />重新扫描会保留别名、说明和分组</span><div class="actions"><Button type="button" variant="outline" @click="cancelEdit">取消</Button><Button type="submit" :disabled="scan.running || pending > 0">保存规则</Button></div></div>
      <div v-if="data.sources.some(s => s.id === draft?.id)" class="source-meta"><span>最近扫描：{{ draft.lastScan ? new Date(draft.lastScan).toLocaleString('zh-CN') : '尚未扫描' }}</span><button type="button" class="text-destructive" :disabled="scan.running" @click="removeSource(draft, true)">移除来源及其独占项目记录</button></div>
    </form>
    <p v-else-if="data.sources.length" class="muted mt-5">点击来源名称，编辑扫描规则、排除目录和默认分组。</p>
    <Dialog :open="Boolean(ignoredId)" @update:open="!$event && (ignoredId = null)"><DialogContent class="sm:max-w-xl"><DialogHeader><DialogTitle>忽略的项目</DialogTitle><DialogDescription>恢复后，项目会在下一次扫描时重新导入。</DialogDescription></DialogHeader><div class="max-h-72 overflow-auto"><div v-for="path in ignoredSource?.ignored" :key="path" class="ignored-row"><span class="truncate" :title="path">{{ path }}</span><Button variant="outline" size="sm" :disabled="scan.running" @click="act({ type: 'restore_ignored', id: ignoredId!, path }, '忽略项已恢复')">恢复</Button></div><p v-if="!ignoredSource?.ignored.length" class="muted">没有忽略的项目。</p></div></DialogContent></Dialog>
  </section>
</template>

<style scoped>
.source-row { display:grid; grid-template-columns:1.1fr 1.8fr .8fr 130px 125px; gap:14px; align-items:center; padding:16px 20px; border-bottom:1px solid var(--border); font-size:13px; }.source-row:last-child { border-bottom:0; }.source-head { color:var(--muted-foreground); background:var(--muted); font-size:12px; padding-block:12px; }.source-row.active { background:var(--accent); }.source-name { display:flex; align-items:center; gap:8px; text-align:left; font-weight:500; }.source-path { text-align:left; overflow:hidden; text-overflow:ellipsis; white-space:nowrap; }.source-form { margin-top:22px; padding:24px; }.source-footer { display:flex; align-items:center; justify-content:space-between; margin-top:28px; gap:12px; font-size:12px; }.source-meta { display:flex; justify-content:space-between; margin-top:22px; padding-top:16px; border-top:1px solid var(--border); font-size:12px; color:var(--muted-foreground); }.ignored-row { display:flex; align-items:center; gap:16px; padding-block:8px; }.ignored-row>span:first-child { flex:1; }
@media(max-width:1200px) { .source-row { grid-template-columns:1fr 1.5fr .7fr 55px 85px; gap:8px; padding:12px; }.status-label { display:none; }.source-footer>span { max-width:240px; } }
</style>
