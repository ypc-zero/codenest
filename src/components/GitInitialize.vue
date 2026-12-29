<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { FolderGit2, GitBranch, TriangleAlert } from '@lucide/vue'
import { branchNameError } from '@/composables/useGitBranches'
import { previewGit } from '@/lib/git'
import templates from '@/lib/gitIgnoreTemplates.json'
import type { GitDirectory, InitRequest } from '@/lib/gitSetup'

/** 目录来自桌面端只读检查。即使目录名相同，令牌变化也必须重新确认。 */
const props = defineProps<{
  /** 当前已识别的目录和安全状态。 */ directory: GitDirectory
  /** 标签在前台且没有其他模态窗口。 */ active: boolean
  /** 正在读回或写入时不接受重复确认。 */ busy: boolean
  /** 仅指本标签已发出的初始化操作。 */ initializing: boolean
}>()
/** 上层统一处理写入、状态读回和错误反馈。 */
const emit = defineEmits<{ initialize: [request: InitRequest]; refresh: []; repair: []; back: [] }>()
/** 各类目录错误的标题和恢复建议，底层诊断原样补充显示。 */
const reasons: Record<GitDirectory['kind'], [string, string]> = {
  plain: ['此目录尚未使用 Git', ''],
  repository: ['无法读取已有仓库', '请检查仓库状态后重新读取。'],
  bare: ['这是一个裸仓库', '请打开含有工作树的目录，才能查看文件和提交改动。'],
  missingGit: ['未找到 Git', '请安装 Git for Windows，确认终端可以运行 git，再重新打开 CodeNest。'],
  unavailable: ['项目目录无法访问', '请检查磁盘连接和访问权限。项目已移动时，可重新选择目录并保留原有资料。'],
  blocked: ['无法安全初始化', '请检查当前目录和上级目录中的 Git 数据，然后重新读取。'],
}
/** 预览阶段只修改表单状态，不触发目录写入。 */
const branch = ref(props.directory.defaultBranch)
const template = ref('')
const choice = computed(() => templates.find(item => item.id === template.value))
const invalid = computed(() => branchNameError(branch.value))
/** 确认页独立持有用户刚才看到的参数，避免后台变化后替换目标。 */
const pending = ref<InitRequest | null>(null)
const cancel = ref<HTMLButtonElement>()
const input = ref<HTMLInputElement>()
/** 目录从不可用恢复为普通目录时重新采用默认分支。同一普通目录刷新则保留手动输入。 */
watch([() => props.directory.token, () => props.directory.path, () => props.directory.kind, () => props.directory.hasIgnore, () => props.active],
  ([, path, kind, occupied], [, oldPath, oldKind]) => {
    pending.value = null
    const changed = path !== oldPath || kind !== oldKind
    if (changed) branch.value = props.directory.defaultBranch
    if (changed || occupied) template.value = ''
  })

/** 第一阶段仅展示即将创建的文件，焦点落到返回按钮，防止连续回车直接建仓。 */
async function review() {
  if (!props.active || props.busy || invalid.value || props.directory.kind !== 'plain' || !props.directory.token) return
  pending.value = {
    branch: branch.value, expected: props.directory.token,
    template: props.directory.hasIgnore ? null : choice.value?.id ?? null,
  }
  await nextTick()
  if (props.active) cancel.value?.focus()
}

/** 返回编辑保留之前的选择，用户无需重新填写分支。 */
async function edit() {
  if (props.busy) return
  pending.value = null
  await nextTick()
  if (props.active) input.value?.focus()
}

/** 仅确认按钮允许写入。桌面端仍会重新识别目录与分支，预览始终只读。 */
function confirm() {
  const request = pending.value
  if (previewGit || props.busy || !props.active || !request || request.expected !== props.directory.token) return
  pending.value = null
  emit('initialize', request)
}
</script>

<template>
  <div class="init-view">
    <section v-if="directory.kind !== 'plain'" class="init-panel" role="alert">
      <h3><TriangleAlert class="ic" />{{ reasons[directory.kind][0] }}</h3>
      <p v-if="directory.path" class="location mono">{{ directory.path }}</p>
      <p>{{ reasons[directory.kind][1] }}</p>
      <p v-if="directory.message && directory.message !== reasons[directory.kind][1]" class="diagnostic">{{ directory.message }}</p>
      <footer>
        <button class="btn" type="button" @click="emit('back')">返回总览</button>
        <button v-if="directory.kind === 'unavailable'" class="btn" type="button" :disabled="busy || previewGit || !active" @click="emit('repair')">修正路径</button>
        <button class="btn primary" type="button" :disabled="busy" @click="emit('refresh')">重新读取</button>
      </footer>
    </section>
    <section v-else class="init-panel" aria-label="初始化本地仓库" @keydown.esc="pending && !$event.isComposing && edit()">
      <h3><FolderGit2 class="ic" />{{ pending ? '确认初始化仓库' : '此目录尚未使用 Git' }}</h3>
      <p class="location mono">{{ directory.path }}</p>
      <template v-if="pending">
        <p>将在此目录创建 <code>.git</code>，初始分支为 <bdi class="mono">{{ pending.branch }}</bdi>。</p>
        <p v-if="pending.template">同时新建 <code>.gitignore</code>，使用 {{ choice?.label }} 模板。</p>
        <p v-else>{{ directory.hasIgnore ? '保留已有的 .gitignore。' : '不创建 .gitignore。' }}</p>
        <p>保留现有文件，不会自动暂存、提交或连接远端。</p>
        <footer>
          <button ref="cancel" class="btn" type="button" :disabled="busy" @click="edit">返回修改</button>
          <button class="btn primary" type="button" :disabled="busy || !active || previewGit" @click="confirm">确认初始化</button>
        </footer>
      </template>
      <form v-else @submit.prevent="review">
        <label>初始分支
          <input ref="input" v-model="branch" class="f-input mono" :disabled="busy" aria-label="初始分支" :aria-invalid="!!invalid"
            autocomplete="off" spellcheck="false" placeholder="main" @keydown.enter="$event.isComposing && $event.preventDefault()" />
        </label>
        <p v-if="invalid" class="diagnostic" role="alert">{{ invalid }}</p>
        <label>.gitignore
          <select v-model="template" class="f-select" aria-label="忽略文件模板" :disabled="busy || directory.hasIgnore">
            <option value="">{{ directory.hasIgnore ? '保留已有文件' : '不创建' }}</option>
            <option v-for="item in templates" :key="item.id" :value="item.id">{{ item.label }}</option>
          </select>
        </label>
        <p v-if="directory.hasIgnore">目录中已有同名文件或链接，将原样保留。</p>
        <details v-else-if="choice" open>
          <summary>预览 {{ choice.label }} 忽略规则</summary>
          <pre class="mono">{{ choice.content }}</pre>
        </details>
        <p v-else>可选用模板排除依赖、构建产物等文件。初始化后由你选择要暂存的文件。</p>
        <footer>
          <button class="btn" type="button" :disabled="busy" @click="emit('back')">返回总览</button>
          <button class="btn primary" type="submit" :disabled="busy || !active || !!invalid || !directory.token">
            <GitBranch class="ic ic-xs" />{{ initializing ? '正在初始化…' : '初始化仓库…' }}
          </button>
        </footer>
      </form>
    </section>
  </div>
</template>

<style scoped>
/* 表单沿用工作台的纸面和输入控件。窄窗通过纵向滚动保留路径、预览和确认按钮。 */
.init-view { display:flex; flex:1; min-height:0; overflow:auto; padding:22px; }
.init-panel { margin:auto; width:min(100%, 460px); min-width:0; font-size:12px; overflow-wrap:anywhere; }
h3 { display:flex; gap:7px; align-items:center; margin:0; font-size:15px; font-weight:620; }
p { margin:7px 0; line-height:1.65; color:var(--ink-2); white-space:pre-wrap; }
.location { font-size:12px; user-select:text; padding-bottom:12px; border-bottom:1px solid var(--line); }
label { margin:14px 0 6px; display:grid; grid-template-columns:82px minmax(0,1fr); align-items:center; font-weight:550; }
input, select { min-height:30px; font-weight:400; }
.diagnostic { color:var(--danger-ink); }
details { margin-top:12px; color:var(--ink-2); }
summary { cursor:pointer; }
pre { background:var(--soft); padding:9px 12px; font-size:11px; line-height:1.5; overflow:auto; max-height:min(24vh, 176px); border-radius:var(--r-ctl); user-select:text; }
footer { display:flex; justify-content:flex-end; flex-wrap:wrap; gap:8px; margin-top:18px; }
</style>
