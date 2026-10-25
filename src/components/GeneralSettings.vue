<script setup lang="ts">
import { computed } from 'vue'
import { Download, FolderOpen, Monitor, Moon, Sun, Upload } from '@lucide/vue'
import { Button } from '@/components/ui/button'
import { Switch } from '@/components/ui/switch'
import { act, clone, data, directory, exportConfig, importConfig, native, previewImport, revealData, scan } from '@/composables/useWorkspace'
import { ask } from '@/composables/useDialog'
import type { Settings } from '@/lib/types'

/** 三种外观模式及其语义图标。 */
const themes = [{ id: 'light', name: '浅色', icon: Sun }, { id: 'dark', name: '深色', icon: Moon }, { id: 'system', name: '跟随系统', icon: Monitor }] as const
const summary = computed(() => `${data.value.projects.length} 个项目 · ${data.value.groups.length} 个分组 · ${data.value.tools.length} 个打开方式`)
/** 外观即时保存；提交失败不更改已保存值。 */
function setTheme(theme: Settings['theme']) { void act({ type: 'save_settings', settings: { ...clone(data.value.settings), theme } }, '') }
/** 导入先显示确切数量和替换影响，确认后才提交快照。 */
async function importFile() {
  const snapshot = await previewImport(); if (!snapshot) return
  if (await ask({ title: '导入并替换当前配置？', description: `将导入 ${snapshot.projects.length} 个项目、${snapshot.sources.length} 个来源、${snapshot.groups.length} 个分组和 ${snapshot.tools.length} 个工具。当前配置会自动备份；不会执行任何程序或扫描目录。`, confirm: '备份并导入', danger: true })) await importConfig(snapshot)
}
</script>

<template>
  <section class="settings-page general-settings"><header class="page-heading"><div><h1>通用与外观</h1><p>让工作台适合你的工作习惯</p></div></header>
    <div class="panel settings-section"><h2 class="section-title">外观主题</h2><p class="muted mb-5">选择浅色、深色，或随 Windows 系统主题切换。</p><div class="theme-options"><button v-for="theme in themes" :key="theme.id" :class="{ active: data.settings.theme === theme.id }" :aria-pressed="data.settings.theme === theme.id" @click="setTheme(theme.id)"><component :is="theme.icon" :size="24" /><span>{{ theme.name }}</span><span v-if="data.settings.theme === theme.id" class="theme-dot" /></button></div></div>
    <div class="panel settings-section"><h2 class="section-title">启动行为</h2><div class="setting-row"><div><label for="refresh-start">启动时后台刷新</label><p class="muted">先展示已保存的项目，再扫描启用的来源目录。</p></div><Switch id="refresh-start" :model-value="data.settings.refreshOnStart" @update:model-value="act({ type: 'save_settings', settings: { ...clone(data.settings), refreshOnStart: $event } })" /></div><p class="muted text-xs mt-5">关闭窗口即退出应用，不在后台或托盘中常驻。</p></div>
    <div class="panel settings-section"><h2 class="section-title">本地数据</h2><p class="muted mb-4">{{ summary }}</p><div class="data-path"><FolderOpen class="icon" /><span>{{ native ? directory : '浏览器预览数据 · 与桌面数据库隔离' }}</span><Button variant="outline" size="sm" :disabled="!native" @click="revealData">打开数据目录</Button></div><div class="setting-row mt-6"><div><strong>配置导入与导出</strong><p class="muted">包含项目备注、分组和工具设置，不包含项目源文件。</p></div><div class="actions"><Button variant="outline" :disabled="scan.running" @click="importFile"><Upload class="icon" />导入配置</Button><Button variant="outline" @click="exportConfig"><Download class="icon" />导出配置</Button></div></div></div>
    <div class="about"><span class="font-semibold">Fast Project</span><span>0.1.0</span><span>本地运行 · 无需账号 · 项目文件始终由你管理</span></div>
  </section>
</template>

<style scoped>
.general-settings { max-width:1100px; }.settings-section { padding:24px; margin-bottom:20px; }.theme-options { display:flex; gap:14px; }.theme-options button { display:flex; align-items:center; gap:14px; min-width:160px; padding:19px; border:1px solid var(--border); border-radius:8px; position:relative; }.theme-options button.active { border-color:var(--primary); background:var(--accent); color:var(--primary); }.theme-dot { width:6px; height:6px; border-radius:100%; background:var(--primary); margin-left:auto; }.setting-row { display:flex; justify-content:space-between; align-items:center; gap:20px; }.setting-row p { margin-top:6px; font-size:12px; }.data-path { display:flex; align-items:center; gap:12px; background:var(--muted); padding:12px; border-radius:6px; }.data-path span { flex:1; overflow-wrap:anywhere; font-size:12px; }.about { display:flex; gap:16px; color:var(--muted-foreground); font-size:12px; padding:8px; }
</style>
