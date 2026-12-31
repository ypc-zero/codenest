<script setup lang="ts">
import { computed, nextTick, onMounted, ref } from 'vue'
import { FolderOpen, GitBranch, LockKeyhole } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { branchNameError } from '@/composables/useGitBranches'
import { data, defaultTool, openWorktreeProject, chooseDirectory } from '@/composables/useWorkspace'
import type { GitRepository } from '@/lib/git'
import { loadGitLocalBranches, type LocalBranch } from '@/lib/gitBranches'
import { launchWorktree, previewRemoval, previewWorktree, removalBlock, selectedTree, treeLabel, worktreeDetail,
  type WorktreeDetail, type WorktreeRequest, type WorktreeTarget, type WorktreeInput } from '@/lib/gitWorktrees'

/** 每次打开只属于同一项目及其选择版本。刷新、切仓或并行操作会卸载整个弹窗。 */
const props = defineProps<{ projectId: string; repo: GitRepository; target: WorktreeTarget; tabs: string[] }>()
const emit = defineEmits<{
  close: []; apply: [request: WorktreeRequest]; openGit: [id: string]; picking: [value: boolean]
}>()
const { projectId, repo } = props
const expected = repo.writeToken
const entry = props.target.kind === 'view' ? props.target.entry : undefined
const available = entry && entry.available && !entry.bare && !entry.prunable
const detail = ref<WorktreeDetail>()
const branches = ref<LocalBranch[]>([])
const newBranch = ref(true)
const name = ref('')
const existing = ref('')
const path = ref('')
const reason = ref('')
const loading = ref(false)
const error = ref('')
const cancel = ref<HTMLButtonElement>()
const field = ref<HTMLInputElement>()
/** 仅明确的终态按钮可以消费确认。返回表单时丢弃整份预检。 */
const confirmation = ref<{ request: WorktreeRequest; path: string; branch: string | null; oid: string | null }>()
const action = computed(() => confirmation.value?.request.action)
const labels = { add: '确认创建', remove: '确认移除', lock: '确认锁定', unlock: '确认解锁' }
/** 同名分支不能替代选择项。工作树占用信息来自现有本地分支服务。 */
const choices = computed(() => branches.value.filter(row => !row.worktreePath && !(repo.headState === 'branch' && row.name === repo.branch)))
const branch = computed(() => newBranch.value ? name.value : existing.value)
const problem = computed(() => newBranch.value ? branchNameError(name.value, branches.value)
  : choices.value.some(row => row.name === existing.value) ? '' : '请选择未被占用的本地分支。')
/** 路径由后端按项目数据库的规则规范化，保留已有项目独立的工具偏好。 */
const project = computed(() => data.value.projects.find(item => item.path === detail.value?.path))
const tools = computed(() => (['editor', 'terminal'] as const).flatMap(kind => {
  const id = kind === 'editor' ? data.value.settings.editorId : data.value.settings.terminalId
  const tool = project.value ? defaultTool(project.value, kind) : data.value.tools.find(t => t.id === id && t.enabled && t.kind === kind)
  return tool ? [tool] : []
}))
const canManage = computed(() => !!entry && available && !entry.current && !entry.main && !repo.mergeState && !!detail.value)
const blocked = computed(() => {
  if (!entry || !detail.value) return ''
  const info = detail.value
  return removalBlock(entry, props.tabs, info.path) || (info.busy ? '操作尚未完成，请先核对该工作树。'
    : info.staged + info.unstaged + info.untracked ? '请先处理这个目录中的改动和未跟踪文件。' : '')
})

/** 避免连续点击发出重复请求，错误保留在原表单。卸载的组件不能把结果交给下一次选择。 */
async function run(job: () => Promise<void>) {
  if (loading.value) return
  loading.value = true
  error.value = ''
  try { await job() }
  catch (cause) { error.value = cause instanceof Error ? cause.message : String(cause) }
  finally { loading.value = false }
}

/** 只主动读取本次详情或创建所需的本地分支，不自动提交。 */
onMounted(() => run(async () => {
  if (!entry) branches.value = (await loadGitLocalBranches(projectId, expected)).branches
  else if (available) detail.value = await worktreeDetail(projectId, expected, entry)
}))

/** 选择已有父目录，补入建议名称供用户编辑。新目录必须由预检确认不存在。 */
function chooseParent() {
  void run(async () => {
    emit('picking', true)
    try {
      const parent = await chooseDirectory('选择新工作树的父目录')
      if (parent) path.value = parent.replace(/[\\/]+$/, '') + '\\' + (branch.value.split('/').at(-1) || '')
    } finally { emit('picking', false) }
    await nextTick()
    field.value?.focus()
  })
}

/** 先冻结选择和预检结果，下一屏默认焦点始终在返回按钮。 */
async function review(kind: WorktreeRequest['action']) {
  await run(async () => {
    if (kind === 'add') {
      if (entry || !path.value.trim() || problem.value) return
      const input: WorktreeInput = { path: path.value, branch: branch.value, newBranch: newBranch.value }
      const preview = await previewWorktree(projectId, expected, input)
      if (!input.newBranch && choices.value.find(row => row.name === input.branch)?.oid !== preview.oid)
        throw new Error('已有分支指向已变化，请刷新后重选。')
      confirmation.value = { ...preview, request: { action: 'add', expected, input, token: preview.token } }
    } else {
      if (!entry || !canManage.value) return
      const selection = selectedTree(entry)
      if (kind === 'remove') {
        if (blocked.value) return
        const preview = await previewRemoval(projectId, expected, entry)
        confirmation.value = { ...preview, request: { action: kind, expected, selection, token: preview.token } }
      } else {
        if ((kind === 'unlock') !== entry.locked) return
        confirmation.value = { ...entry, request: { action: kind, expected, selection, reason: '' } }
      }
    }
  })
  if (confirmation.value) await nextTick(() => cancel.value?.focus())
}

/** 隐式回车和连续双击不会进入写入，确认时重新检查是否仍允许移除。 */
function submit(event: MouseEvent) {
  const request = confirmation.value?.request
  if (event.detail > 1 || !request || loading.value || (request.action === 'remove' && blocked.value)) return
  if (request.action === 'lock') request.reason = reason.value.trim()
  loading.value = true
  emit('apply', request)
}

/** 已经收录的工作树优先激活对应标签，首次添加需要明确按钮。 */
function open() {
  if (!entry || !detail.value) return
  void run(async () => {
    const id = await openWorktreeProject(projectId, expected, entry, !project.value)
    emit('openGit', id)
  })
}

/** 不向前端暴露拼接外部启动参数的能力。 */
function launch(toolId: string | null) {
  if (!entry || !detail.value) return
  void run(async () => {
    await launchWorktree(projectId, expected, entry, toolId)
    emit('close')
  })
}

/** 返回只恢复原输入和选择，不复用任何写入授权。 */
function back() {
  confirmation.value = undefined
  reason.value = ''
  error.value = ''
  void nextTick(() => (field.value ?? cancel.value)?.focus())
}
</script>

<template>
  <Dialog :open="true" @update:open="!$event && emit('close')">
    <DialogContent class="worktree-dialog sm:max-w-lg" @open-auto-focus.prevent="(field ?? cancel)?.focus()"
      @escape-key-down="$event.isComposing && $event.preventDefault()">
      <DialogHeader>
        <DialogTitle><span class="tree-title"><GitBranch class="ic ic-sm" />{{ action ? labels[action] + '工作树' : entry ? '工作树详情' : '新建工作树' }}</span></DialogTitle>
        <DialogDescription>
          <template v-if="action === 'remove'">将删除下面的整个工作树目录和 Git 登记。保留本地分支和项目记录。请勿同时编辑该目录。</template>
          <template v-else-if="action === 'lock'">锁定后 Git 会保护工作树登记，文件仍可正常编辑。</template>
          <template v-else-if="action === 'unlock'">解除 Git 对这棵工作树的锁定保护，保留目录和文件。</template>
          <template v-else-if="entry">{{ entry.main ? '主工作树' : '关联工作树' }}{{ entry.current ? ' · 当前检出' : '' }}{{ entry.locked ? ' · 已锁定' : '' }}</template>
          <template v-else>在独立目录检出分支。当前工作树的分支、暂存区和本地改动保持不变。</template>
        </DialogDescription>
      </DialogHeader>
      <template v-if="confirmation || entry">
        <dl class="facts">
          <dt>{{ action === 'remove' ? '删除目录' : '目录' }}</dt><dd><bdi>{{ confirmation?.path ?? entry?.path }}</bdi></dd>
          <dt>{{ action === 'add' && newBranch ? '新分支' : '分支' }}</dt>
          <dd><bdi>{{ confirmation?.branch ?? (entry && treeLabel(entry)) }}</bdi></dd>
          <dt>提交</dt><dd class="mono">{{ confirmation?.oid ?? entry?.oid ?? '尚无提交' }}</dd>
          <template v-if="entry?.reason"><dt><span class="tree-title"><LockKeyhole class="ic ic-xs" />锁定原因</span></dt><dd>{{ entry.reason }}</dd></template>
          <template v-if="!action && detail">
            <dt>改动</dt><dd>{{ detail.busy ? '有待核对操作 · ' : '' }}已暂存 {{ detail.staged }} · 未暂存 {{ detail.unstaged }} · 未跟踪 {{ detail.untracked }}</dd>
          </template>
        </dl>
        <template v-if="action === 'lock'">
          <label for="wt-reason">锁定原因（可选）</label>
          <input id="wt-reason" v-model="reason" class="f-input" maxlength="200" placeholder="例如，保留外接盘上的检出" />
        </template>
        <p v-if="action === 'remove'" class="warning">目录删除后无法从回收站恢复。请核对完整路径和提交。</p>
        <template v-if="!action && entry">
          <p v-if="!available">此登记无法作为工作树打开。请在磁盘上核对目录，应用不会自动清理。</p>
          <div v-else-if="detail" class="tools">
            <button v-if="!entry.current" type="button" class="btn primary" :disabled="loading" @click="open">{{ project ? '打开工作台' : '添加并打开' }}</button>
            <button type="button" class="btn" :disabled="loading" @click="launch(null)">打开文件夹</button>
            <button v-for="tool in tools" :key="tool.id" class="btn" type="button" :disabled="loading" @click="launch(tool.id)">{{ tool.name }}</button>
          </div>
          <p v-if="repo.mergeState">当前仓库存在待处理操作，请先处理后再管理工作树。</p>
          <p v-else-if="blocked">{{ blocked }}</p>
          <p v-else-if="canManage && !error">改动统计不含被忽略的文件。移除前会另外核对目录内容。</p>
        </template>
      </template>
      <template v-else>
        <div class="tools" role="group" aria-label="分支来源">
          <button v-for="option in [true, false]" :key="String(option)" type="button" class="btn xs"
            :aria-pressed="newBranch === option" :disabled="loading" @click="newBranch = option; error = ''">{{ option ? '新建分支' : '已有分支' }}</button>
        </div>
        <template v-if="newBranch">
          <label for="wt-branch">从当前提交新建分支</label>
          <input id="wt-branch" ref="field" v-model="name" class="f-input mono" spellcheck="false" placeholder="例如 feature/review"
            :readonly="loading" @input="error = ''" />
        </template>
        <template v-else>
          <label for="wt-existing">未被占用的本地分支</label>
          <select id="wt-existing" v-model="existing" class="f-input" :disabled="loading" @change="error = ''">
            <option value="" disabled>{{ choices.length ? '选择分支' : '暂无可用分支' }}</option>
            <option v-for="row in choices" :key="row.name" :value="row.name">{{ row.name }} · {{ row.oid.slice(0, 10) }}</option>
          </select>
        </template>
        <p v-if="branch && problem" role="alert">{{ problem }}</p>
        <label for="wt-path">新目录的完整路径</label>
        <div class="path-field">
          <input id="wt-path" v-model="path" class="f-input mono" spellcheck="false" placeholder="例如 D:\Code\review"
            :readonly="loading" @input="error = ''" />
          <button type="button" class="btn" :disabled="loading" @click="chooseParent"><FolderOpen class="ic ic-sm" />选父目录</button>
        </div>
        <p>请选择仓库之外的已有父目录，最后一级目录须尚未创建。</p>
      </template>
      <p v-if="loading" role="status">正在核对工作树…</p>
      <p v-if="error" role="alert">{{ error }}</p>
      <div class="buttons" :class="{ 'removal-confirm': action === 'remove' }">
        <button ref="cancel" type="button" class="btn" @click="action ? back() : emit('close')">{{ action ? '返回' : entry ? '关闭' : '取消' }}</button>
        <button v-if="action" class="btn" type="button" :class="action === 'remove' ? 'danger' : 'primary'"
          :disabled="loading || (action === 'remove' && !!blocked)" @click="submit">{{ labels[action] }}</button>
        <button v-else-if="!entry" class="btn primary" type="button" :disabled="loading || !!problem || !path.trim()" @click="review('add')">预览创建</button>
        <template v-else-if="canManage">
          <button type="button" class="btn" :disabled="loading" @click="review(entry.locked ? 'unlock' : 'lock')">{{ entry.locked ? '解锁…' : '锁定…' }}</button>
          <button type="button" class="btn danger" :disabled="loading || !!blocked" @click="review('remove')">安全移除…</button>
        </template>
      </div>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* Dialog 通过 Portal 挂载，约束滚动区并允许长路径、提交号及按钮在高缩放时换行。 */
:global(.worktree-dialog[data-slot="dialog-content"]) { max-height: calc(100dvh - 32px); overflow: auto; gap: 12px; }
.facts { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 8px 16px; padding: 12px; border: 1px solid var(--line); border-radius: var(--r-ctl); }
.tree-title { display: inline-flex; gap: 6px; align-items: center; vertical-align: middle; }
.facts, label, p { font-size: 12px; overflow-wrap: anywhere; }
.facts dt, p { color: var(--ink-2); }
.facts dd { user-select: text; white-space: pre-wrap; }
.tools, .buttons, .path-field { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
.path-field input { flex: 1 1 180px; }
.f-input { width: 100%; min-width: 0; }
.buttons { justify-content: flex-end; padding-top: 12px; border-top: 1px solid var(--line); }
/* 进入确认后将移除按钮与上一步入口错开，避免第二击落在相同位置。 */
.removal-confirm .danger { margin-right: auto; order: -1; }
.btn[aria-pressed="true"] { background: var(--sel-bg); border-color: var(--ink-2); }
.btn { max-width: 100%; overflow-wrap: anywhere; white-space: normal; height: auto; min-height: 28px; }
.warning, [role="alert"] { color: var(--danger-ink); }
</style>
