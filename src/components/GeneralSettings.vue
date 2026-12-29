<script setup lang="ts">
import { computed, shallowRef } from 'vue'
import { Download, Upload } from '@lucide/vue'
import { appearance, densities, effectiveTone, radii, setTone, tones as palettes } from '@/composables/useAppearance'
import { act, clone, data, directory, exportConfig, importConfig, native, pending, previewImport, revealData, scan } from '@/composables/useWorkspace'
import type { Snapshot } from '@/lib/types'
// 与前端包共用版本号，避免设置面板独自保留上一次交付的版本。
import { version as appVersion } from '../../package.json'

/** 配色保留跟随系统选项，行距和圆角对应全局样式令牌。 */
const tones = { ...palettes, system: '跟随系统' } as const
const selectedTone = computed(() => data.value.settings.theme === 'system' ? 'system' : effectiveTone.value)
/** 保留原生读取的快照本体，只有明确确认后才调用导入。 */
const snapshot = shallowRef<Snapshot | null>(null)
const title = computed(() => snapshot.value ? '导入配置预览' : '')
/** 取消预览不触发导入，失败时保留预览以便重试。 */
function back() { snapshot.value = null }
/** 在右侧窗格内展示文件中的记录数量。 */
async function importFile() { snapshot.value = await previewImport() }
/** 工作区服务负责先备份、再事务替换。 */
async function replaceConfig() {
  if (snapshot.value && !pending.value && !scan.value.running && await importConfig(snapshot.value)) back()
}
/** 只切换启动刷新，不覆盖最新的配色与默认工具。 */
function toggleRefresh() {
  const settings = clone(data.value.settings)
  void act({ type: 'save_settings', settings: { ...settings, refreshOnStart: !settings.refreshOnStart } }, '')
}
defineExpose({ title, back })
</script>

<template>
  <template v-if="snapshot">
    <div v-if="native" class="set-subview-banner">
      导入将整体替换项目清单和设置。替换前自动备份当前配置到数据目录，不会修改项目文件或启动工具。请确认配置来自可信来源。
    </div>
    <div v-else class="set-subview-banner">使用内置示例预览导入。确认后将重置浏览器中的示例资料，不影响桌面应用。</div>
    <div class="set-card">
      <div class="set-row"><div class="set-meta"><strong>项目记录</strong><span>包含别名、说明与收藏</span></div>{{ snapshot.projects.length }} 项</div>
      <div class="set-row"><div class="set-meta"><strong>分组归属</strong></div>{{ snapshot.groups.length }} 个分组</div>
      <div class="set-row"><div class="set-meta"><strong>来源目录与规则</strong><span>包含扫描深度与排除目录</span></div>{{ snapshot.sources.length }} 个来源</div>
      <div class="set-row"><div class="set-meta"><strong>打开方式与默认项</strong></div>{{ snapshot.tools.length }} 个工具</div>
    </div>
    <div class="s-actions justify-end">
      <button class="btn xs ghost" :disabled="pending > 0" @click="back">取消</button>
      <button class="btn xs primary" :disabled="pending > 0 || scan.running" @click="replaceConfig">{{ native ? '备份并导入' : '恢复示例资料' }}</button>
    </div>
  </template>
  <template v-else>
    <section>
      <h4 class="set-title">外观与密度</h4>
      <div class="set-card">
        <div class="set-row">
          <div class="set-meta"><strong>配色主题</strong><span>当前使用{{ tones[effectiveTone] }}</span></div>
          <div class="seg" role="group" aria-label="配色主题">
            <button v-for="(label, value) in tones" :key="value" :class="{ active: selectedTone === value }"
              :aria-pressed="selectedTone === value" :disabled="pending > 0" @click="setTone(value)">{{ label }}</button>
          </div>
        </div>
        <div class="set-row">
          <div class="set-meta"><strong>信息密度</strong><span>项目列表行高 40 或 31 像素</span></div>
          <div class="seg" role="group" aria-label="信息密度">
            <button v-for="(label, value) in densities" :key="value" :class="{ active: appearance.density === value }"
              :aria-pressed="appearance.density === value" @click="appearance.density = value">{{ label }}</button>
          </div>
        </div>
        <div class="set-row">
          <div class="set-meta"><strong>圆角幅度</strong><span>外框圆角 6 或 9 像素</span></div>
          <div class="seg" role="group" aria-label="圆角幅度">
            <button v-for="(label, value) in radii" :key="value" :class="{ active: appearance.radius === value }"
              :aria-pressed="appearance.radius === value" @click="appearance.radius = value">{{ label }}</button>
          </div>
        </div>
        <div class="set-row">
          <div class="set-meta"><strong>启动时后台刷新</strong><span>先显示项目清单，再扫描已启用的来源。</span></div>
          <button class="switch" role="switch" aria-label="启动时后台刷新" :aria-checked="data.settings.refreshOnStart"
            :disabled="pending > 0" @click="toggleRefresh" />
        </div>
      </div>
    </section>
    <section>
      <h4 class="set-title">数据与备份</h4>
      <div class="set-card">
        <div class="set-row">
          <div class="set-meta"><strong>{{ native ? 'SQLite 数据目录' : '浏览器预览数据' }}</strong>
            <span class="mono" :title="directory">{{ native ? directory : '与桌面数据库隔离' }}</span>
          </div>
          <button class="btn xs" :disabled="!native" @click="revealData">打开目录</button>
        </div>
        <div class="set-row">
          <div class="set-meta"><strong>配置导出与导入</strong>
            <span>{{ data.projects.length }} 个项目 · {{ data.groups.length }} 个分组 · {{ data.tools.length }} 个工具</span>
          </div>
          <div class="s-actions">
            <button class="btn xs" @click="exportConfig"><Download class="ic ic-xs" />导出</button>
            <button class="btn xs" :disabled="scan.running || pending > 0" @click="importFile"><Upload class="ic ic-xs" />预览导入</button>
          </div>
        </div>
      </div>
    </section>
    <p class="s-hint">CodeNest {{ appVersion }} · 配色偏好、密度与圆角仅保存在本机。</p>
  </template>
</template>
