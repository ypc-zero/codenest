<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog'
import { data, defaultTool } from '@/composables/useWorkspace'
import { sideLabel, useGitMergeFlow, type MergeFile, type MergeWriter, type Side } from '@/composables/useGitMergeFlow'
import { openGitFile, type GitChange, type GitRepository } from '@/lib/git'
import type { Project } from '@/lib/types'
import GitDiffPreview from './GitDiffPreview.vue'

/** 仅由真实桌面的普通合并入口挂载，随项目、工作树或视图变化卸载。 */
const props = defineProps<{
  /** 发起合并并关闭预检后，仅接续一次新现场。 */ autoOpen?: boolean
  /** 当前项目和工具偏好。 */ project: Project
  /** 当前工作树快照。 */ repo: GitRepository
  /** 读回或写入时禁止使用先前的快照。 */ updating: boolean
  /** 复用工作台的后台读回，避免重建弹窗。 */ synchronize: () => Promise<void>
  /** 复用仓库写锁。 */ write: MergeWriter
}>()
/** 交还工作台使用原来的未解决文件选中与预览逻辑。 */
const emit = defineEmits<{ builtin: [change: GitChange]; entered: [] }>()
/** 只有可用的项目配置才能覆盖全局编辑器。 */
const editor = computed(() => defaultTool(props.project, 'editor') ?? defaultTool({ ...props.project, editorId: null }, 'editor'))
/** 其他启用的编辑器按设置中的顺序列出。 */
const others = computed(() => data.value.tools.filter(tool => tool.enabled && tool.kind === 'editor' && tool.id !== editor.value?.id))
/** 触发器与安全返回按钮分别承担弹窗关闭和页内切换时的焦点恢复。 */
const trigger = ref<HTMLButtonElement>()
const back = ref<HTMLButtonElement>()
/** 关闭列表只清理内存，不应用待选版本。 */
const opened = ref(false)
/** 文件菜单用路径标识，支持中文、空格和嵌套目录。 */
const menu = ref<string>()
/** Esc 收起文件操作后，焦点返回当前文件的触发按钮。 */
const menuTrigger = ref<HTMLButtonElement>()
/** 打开失败不退出列表，保留替代入口。 */
const launching = ref(false)
/** 交给内置预览时由父级负责焦点。 */
let builtin = false
/** 工作台切换至后台时组件会卸载，异步响应由组合函数清理。 */
const { flow, ready, choices, warning, busy, confirmation, choose, inspect, cancel, confirm } = useGitMergeFlow(
  () => !opened.value || props.updating ? null : { projectId: props.project.id, repo: props.repo }, props.synchronize, props.write)
const locked = computed(() => props.updating || busy.value || launching.value)
/** 已暂存路径只展示索引语义，不将尚未暂存的正文算作合并结果。 */
const labels = { markers: '仍有冲突', ready: '内容已处理，待暂存', staged: '已暂存', manual: '需要确认' }
/** 当前侧始终排在合入侧之前，名称由原生端提供。 */
const sides: Side[] = ['ours', 'theirs']
/** 聚焦取消操作，避免连续回车触发提交或中止。 */
watch(confirmation, async () => {
  menu.value = undefined
  await nextTick()
  if (opened.value) back.value?.focus()
})
/** 刷新时收起已过期的菜单，保留同一现场的有效选择。 */
watch(flow, () => { menu.value = undefined })
/** 父级已在启动后读回工作树，直接用新快照请求文件状态。 */
watch(() => props.autoOpen, active => {
  if (!active) return
  opened.value = true
  emit('entered')
}, { immediate: true })

/** 仅拦截最内层菜单的退出键，其他情况由弹窗处理返回或关闭。 */
function escapeMenu(event: KeyboardEvent) {
  if (menu.value === undefined) return
  event.preventDefault()
  menu.value = undefined
  menuTrigger.value?.focus()
}

/** 重开列表始终从磁盘核对。失败时不复用上次已关闭的页面。 */
async function showList() {
  builtin = false
  await props.synchronize()
  // 外部已经结束合并或切换标签时，触发按钮会随组件卸载。
  if (trigger.value?.isConnected) opened.value = true
}

/** 先退出确认页；仅在列表层关闭整个流程。请求期间允许放弃核对。 */
function dismiss() {
  if (confirmation.value) return cancel()
  cancel()
  warning.value = ''
  choices.value.clear()
  menu.value = undefined
  opened.value = false
}

/** 打开单个工作区文件，禁止将路径拼入命令行或绕过原生目录校验。 */
async function external(file: MergeFile, toolId?: string) {
  if (locked.value || !flow.value?.files.includes(file)) return
  const repo = props.repo
  launching.value = true
  warning.value = ''
  try {
    await openGitFile(props.project.id, repo.root, file.path, toolId === undefined, toolId)
    menu.value = undefined
  } catch (error) {
    if (props.repo === repo) warning.value = file.path + '：' + String(error) + ' 请尝试其他编辑器、定位文件或内置处理。'
  } finally {
    launching.value = false
  }
}

/** 只允许转到本轮仍为未合并的文件，离开列表时清理待选版本。 */
function preview(file: MergeFile) {
  const change = props.repo.changes.find(item => item.status === 'U' && item.path === file.path)
  if (locked.value || !change) return
  choices.value.clear()
  builtin = true
  opened.value = false
  emit('builtin', change)
}

/** 每次只消费当前确认页；关闭后由工作台持续显示操作结果与备份信息。 */
function apply() {
  if (!confirmation.value || locked.value) return
  void confirm(confirmation.value)
  opened.value = false
}
</script>

<template>
  <button ref="trigger" type="button" class="btn xs" aria-haspopup="dialog" :disabled="updating"
    @click="showList">处理合并</button>
  <Dialog :open="opened" @update:open="!$event && dismiss()">
    <DialogContent class="merge-flow" :show-close-button="false"
      @escape-key-down="escapeMenu"
      @open-auto-focus.prevent="back?.focus()" @close-auto-focus.prevent="!builtin && trigger?.focus()"
      @keydown.enter.capture="$event.repeat && $event.preventDefault()">
      <header>
        <DialogTitle class="heading">{{ confirmation ? confirmation.kind === 'abort' ? '核对中止影响' : '核对合并提交' : '处理合并' }}</DialogTitle>
        <button v-if="!confirmation" type="button" class="btn xs" :disabled="locked" @click="synchronize()">刷新文件</button>
      </header>
      <DialogDescription class="hint">
        <template v-if="confirmation?.kind === 'abort'">中止可能覆盖以下文件及期间编辑。确认后先保护原件和索引，无法保护时停止。无法保证恢复到合并前，请另行保全未跟踪文件。</template>
        <template v-else-if="confirmation">确认后应用选择、暂存核对过的冲突结果并创建合并提交。已暂存路径只提交索引版本。备份可能含敏感信息。</template>
        <template v-else>保存后返回会自动刷新。整文件选择仅在确认提交时写入，可能覆盖当前编辑。稍后处理会清除选择，保留磁盘和索引。</template>
      </DialogDescription>
      <p v-if="warning" class="risk" role="alert" tabindex="0">{{ warning }}</p>
      <main tabindex="0" :key="confirmation?.kind ?? 'list'">
        <template v-if="confirmation">
          <p>工作树 · <bdi>{{ repo.root }}</bdi></p>
          <p>当前提交 · {{ confirmation.review.head }}</p>
          <p>合入提交 · {{ confirmation.review.target }}</p>
          <p>备份 · <bdi>{{ confirmation.review.backup }}</bdi></p>
          <template v-if="confirmation.kind === 'abort'">
            <h3>可能覆盖的路径（{{ confirmation.review.files.length }}）</h3>
            <p v-for="path in confirmation.review.files" :key="path"><bdi>{{ path }}</bdi></p>
          </template>
          <template v-else>
            <p>提交树 · {{ confirmation.review.tree }}</p>
            <p class="message">{{ confirmation.review.message }}</p>
            <h3>全部提交差异（{{ confirmation.review.files.length }}）</h3>
            <section v-for="item in confirmation.review.files" :key="item.path">
              <strong><bdi>{{ item.path }}</bdi> · {{ item.action }}</strong>
              <div class="patch"><GitDiffPreview :diff="item.diff" /></div>
            </section>
          </template>
        </template>
        <p v-else-if="locked && !flow" role="status">正在核对仓库…</p>
        <template v-else-if="flow">
          <h3>将 <bdi>{{ flow.theirs }}</bdi> 合入 <bdi>{{ flow.ours }}</bdi> · {{ flow.files.length }} 个文件</h3>
          <p v-if="flow.blocked" class="risk" role="alert">{{ flow.blocked }}</p>
          <section v-for="file in flow.files" :key="file.path">
            <div class="row">
              <div class="file">
                <strong><bdi>{{ file.path }}</bdi></strong>
                <p v-if="choices.has(file.path)" role="status">已选版本，待应用 · {{ sideLabel(flow, file, choices.get(file.path)!) }}</p>
                <p v-else>{{ labels[file.state] }}<span v-if="file.markers"> · {{ file.markers }} 处标记</span></p>
                <p v-if="file.note && !choices.has(file.path)">{{ file.note }}</p>
                <p v-else-if="file.state === 'manual' && !file.selectable">请在外部处理并暂存，然后刷新。</p>
              </div>
              <button v-if="choices.has(file.path)" type="button" class="btn xs" :disabled="locked" @click="choose(file)">撤销选择</button>
              <button v-if="editor && file.state !== 'staged'" type="button" class="btn xs" :disabled="locked"
                @click="external(file, editor.id)">在 {{ editor.name }} 中打开</button>
              <button type="button" class="btn xs" :aria-expanded="menu === file.path" :disabled="locked"
                @click="menuTrigger = $event.currentTarget as HTMLButtonElement; menu = menu === file.path ? undefined : file.path">文件操作</button>
            </div>
            <div v-if="menu === file.path" class="actions" role="group" :aria-label="file.path">
              <button v-for="tool in others" :key="tool.id" class="btn xs" type="button" :disabled="locked"
                @click="external(file, tool.id)">在 {{ tool.name }} 中打开</button>
              <button type="button" class="btn xs" :disabled="locked" @click="external(file)">定位文件</button>
              <template v-if="file.state !== 'staged'">
                <button type="button" class="btn xs" :disabled="locked" @click="preview(file)">内置处理</button>
                <template v-if="file.selectable">
                  <button v-for="side in sides" :key="side" type="button" class="btn xs" :disabled="locked"
                    :aria-pressed="choices.get(file.path) === side" @click="choose(file, side)">{{ sideLabel(flow, file, side) }}</button>
                </template>
              </template>
            </div>
          </section>
        </template>
      </main>
      <footer>
        <button ref="back" type="button" class="btn" @click="dismiss">{{ confirmation ? '返回列表' : '稍后处理' }}</button>
        <template v-if="!confirmation">
          <button type="button" class="btn danger" :disabled="locked || !repo.writeToken" @click="inspect(true)">中止合并</button>
          <button type="button" class="btn primary" :disabled="locked || !ready" @click="inspect(false)">{{ busy ? '正在核对…' : '继续合并' }}</button>
        </template>
        <button v-else type="button" class="btn" :class="confirmation.kind === 'abort' ? 'danger' : 'primary'"
          :disabled="locked" @click="apply">{{ confirmation.kind === 'abort' ? '确认中止合并' : '确认创建合并提交' }}</button>
      </footer>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 对话框使用独立滚动区，缩放时仍可通过键盘访问底部操作。 */
:global(.merge-flow[data-slot="dialog-content"]) {
  display: flex; flex-direction: column; gap: 0; padding: 0; overflow: auto; color: var(--ink);
  width: min(820px, calc(100vw - 24px)); max-width: none; height: min(620px, calc(100vh - 24px));
  font-size: 12px; line-height: 1.55; overflow-wrap: anywhere;
}
header, footer, .row, .actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
header, footer { padding: 12px 16px; flex: none; }
.heading { font-size: 15px; font-weight: 600; margin-right: auto; }
.hint { color: var(--ink-2); padding: 0 16px 10px; }
.risk { color: var(--warn-ink); background: var(--warn-bg); padding: 8px 16px; white-space: pre-wrap; max-height: 24vh; overflow: auto; }
main { flex: 1; min-height: 100px; overflow: auto; padding: 12px 16px; border-block: 1px solid var(--line); background: var(--island-alt); }
section { padding: 10px 0; border-top: 1px solid var(--line); }
h3, .message { margin: 8px 0; white-space: pre-wrap; }
.file { flex: 1 1 240px; min-width: 0; }
.file p { color: var(--ink-2); }
.actions { margin-top: 8px; }
.btn { max-width: 100%; white-space: normal; height: auto; overflow-wrap: anywhere; }
.btn[aria-pressed=true] { outline: 2px solid var(--focus); }
.patch { display: flex; flex-direction: column; max-height: 38vh; overflow: auto; margin-top: 6px; }
footer > :first-child { margin-right: auto; }
</style>
