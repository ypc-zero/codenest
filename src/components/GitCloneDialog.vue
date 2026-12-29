<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { CircleCheck, FolderDown, FolderOpen, GitBranch, LoaderCircle, ShieldCheck } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { useGitClone } from '@/composables/useGitClone'
import { cloneBlocked, native } from '@/composables/useWorkspace'

/** 一个弹窗只使用本次打开创建的控制器，实例卸载后不保留草稿。 */
const props = defineProps<{
  /** 预检、确认与取消共享的单次克隆状态。 */ state: ReturnType<typeof useGitClone>
}>()
/** 只有用户主动选择完成页操作时才改变所在标签或打开原有的目录选择器。 */
const emit = defineEmits<{
  /** 清除父层对本次控制器的引用。 */ close: []
  /** 根据原生返回的标识在总览中定位。 */ locate: [projectId: string]
  /** 在 Git 工作台中查看已入库的项目。 */ openGit: [projectId: string]
  /** 仅在已落盘但入库失败时提供手动选择目录的入口。 */ add: []
}>()
/** 直接使用控制器提供的响应式状态，模板不复制仓库地址或组装 IPC 请求。 */
const { input, phase, preview, result, problem, cancellation, busy, canConfirm, chooseParent, inspect, back, confirm, cancel, close } = props.state
/** 取消或直接关闭后恢复到原入口；主动跳转时由目标视图决定焦点。 */
const opener = typeof document !== 'undefined' && document.activeElement instanceof HTMLElement ? document.activeElement : null
/** 初次编辑、检查失败或返回修改时的首个输入位置。 */
const address = ref<HTMLInputElement>()
/** 系统目录选择器返回后继续编辑的父目录。 */
const parent = ref<HTMLInputElement>()
/** 浏览器只能操作示例预览，初始焦点无需停在只读输入上。 */
const inspectButton = ref<HTMLButtonElement>()
/** 二次确认默认聚焦安全的返回操作，连续回车不会开始克隆。 */
const backButton = ref<HTMLButtonElement>()
/** 传输开始后聚焦状态文案，避免连续按键误触取消。 */
const progress = ref<HTMLElement>()
/** 完成页优先聚焦定位或关闭，不自动打开工具。 */
const finishButton = ref<HTMLButtonElement>()

/** 在步骤切换完成后才移动焦点，确保被卸载的按钮不会继续接收键盘操作。 */
function focusStep() {
  if (phase.value === 'edit') (native ? address : inspectButton).value?.focus()
  else if (phase.value === 'review') backButton.value?.focus()
  else if (busy.value) progress.value?.focus()
  else if (phase.value === 'done') finishButton.value?.focus()
}
watch(phase, (step, previous) => {
  if (step === 'edit' && previous === 'choosing') parent.value?.focus()
  else focusStep()
}, { flush: 'post' })

/** 切换步骤后按钮位置可能重叠，双击的第二下不能误触确认、取消或完成页操作。保留双击选取路径的行为。 */
function guardRepeatedClick(event: MouseEvent) {
  if (event.detail < 2 || !(event.target instanceof Element) || !event.target.closest('button')) return
  event.preventDefault()
  event.stopPropagation()
  focusStep()
}

/** 遮罩、Esc、关闭按钮和完成页都通过同一关闭检查，不允许中断尚未结束的克隆。 */
function dismiss(action?: 'locate' | 'git' | 'add') {
  /** 控制器销毁前仅取出导航需要的稳定标识，绝不通过目录名称反查。 */
  const id = result.value?.added?.projectId
  if (!close()) return
  emit('close')
  if (action === 'locate' && id) emit('locate', id)
  else if (action === 'git' && id) emit('openGit', id)
  else if (action === 'add') emit('add')
  else void nextTick(() => opener?.focus({ preventScroll: true }))
}
</script>

<template>
  <Dialog :open="phase !== 'closed'" @update:open="!$event && dismiss()">
    <DialogContent class="clone-dialog sm:max-w-xl" :data-phase="phase" :show-close-button="!busy"
      @open-auto-focus.prevent="nextTick(focusStep)" @close-auto-focus.prevent
      @click.capture="guardRepeatedClick" @keydown.enter.capture="$event.repeat && $event.preventDefault()"
      @escape-key-down="($event.isComposing || busy) && $event.preventDefault()"
      @interact-outside="busy && $event.preventDefault()">
      <DialogHeader>
        <DialogTitle class="clone-title">
          <CircleCheck v-if="result" class="ic complete" />
          <FolderDown v-else class="ic" />
          {{ result ? '克隆完成' : busy ? '正在克隆仓库' : preview ? '克隆预览' : '克隆仓库' }}
        </DialogTitle>
        <DialogDescription class="clone-description">
          <template v-if="result?.added">{{ result.added.created ? '项目已加入本机清单。' : '此目录已在本机清单中，可定位到原项目。' }}</template>
          <template v-else-if="result">目录已保留，项目未加入本机清单。可手动添加下方目录，无需重新克隆。</template>
          <template v-else-if="busy">克隆结束后会自动加入本机清单。请等待最终结果。</template>
          <template v-else>请只克隆可信仓库。确认前仅在本机检查，不会联网。</template>
        </DialogDescription>
      </DialogHeader>
      <p v-if="!native" class="clone-example" role="status">浏览器只读示例，不会发起网络请求、写入磁盘或添加项目。</p>

      <template v-if="result">
        <dl class="clone-paths" tabindex="0" aria-label="已保存的仓库路径">
          <dt>保存位置</dt><dd class="mono clone-target" dir="ltr">{{ result.target }}</dd>
        </dl>
        <p v-if="result.warning" class="clone-warning" role="alert">{{ result.warning }}</p>
        <div v-if="result.added" class="form-footer">
          <button ref="finishButton" type="button" class="btn" @click="dismiss('locate')">定位项目</button>
          <button type="button" class="btn primary" @click="dismiss('git')"><GitBranch class="ic ic-sm" />打开 Git 工作台</button>
        </div>
        <div v-else class="form-footer">
          <button ref="finishButton" type="button" class="btn" @click="dismiss()">完成</button>
          <button type="button" class="btn primary" @click="dismiss('add')"><FolderOpen class="ic ic-sm" />手动添加</button>
        </div>
      </template>

      <template v-else-if="preview">
        <dl class="clone-paths" tabindex="0" aria-label="克隆来源与目标">
          <dt>来源</dt><dd class="clone-endpoint" dir="ltr">{{ preview.endpoint }}</dd>
          <dt>完整目标</dt><dd class="mono clone-target" dir="ltr">{{ preview.target }}</dd>
          <dt>父目录</dt><dd class="mono" dir="ltr">{{ preview.parent }}</dd>
          <dt>文件夹名</dt><dd class="mono" dir="ltr">{{ preview.folder }}</dd>
        </dl>
        <template v-if="busy">
          <p ref="progress" class="clone-progress" role="status" tabindex="-1">
            <LoaderCircle class="ic ic-sm animate-spin" />
            {{ cancellation || (phase === 'waiting' ? '正在等待清单更新…' : '正在克隆，请稍候…') }}
          </p>
          <div class="form-footer">
            <button type="button" class="btn" :disabled="phase === 'cancelling'" @click="cancel">取消克隆</button>
          </div>
        </template>
        <template v-else>
          <p class="clone-scope"><ShieldCheck class="ic ic-sm" />
            <span>只检出默认分支，不递归克隆子模块，不覆盖已有目录。<br />不会启动编辑器或构建项目。传输超过 120 秒会停止。</span>
          </p>
          <p v-if="cloneBlocked" class="clone-warning" role="status">{{ cloneBlocked }}</p>
          <div class="form-footer">
            <button ref="backButton" type="button" class="btn" @click="back">返回修改</button>
            <button type="button" class="btn primary" :disabled="!canConfirm" @click="confirm">确认克隆</button>
          </div>
        </template>
      </template>

      <form v-else class="clone-form" autocomplete="off" novalidate @submit.prevent="inspect" @input="problem = ''"
        @keydown.enter="($event.isComposing || $event.keyCode === 229) && $event.preventDefault()">
        <div class="clone-field">
          <label for="clone-address">仓库地址</label>
          <input id="clone-address" ref="address" v-model="input.address" class="f-input mono" required
            autocomplete="off" autocapitalize="off" spellcheck="false" dir="ltr" aria-describedby="clone-address-help"
            placeholder="https://git.example.com/team/repo.git" :readonly="!native || phase !== 'edit'" />
          <small id="clone-address-help">支持 HTTPS、HTTP、SSH、git@host:owner/repo.git 或本机绝对路径。请勿填写密码或令牌。</small>
        </div>
        <div class="clone-field">
          <label for="clone-parent">父目录</label>
          <div class="clone-directory">
            <input id="clone-parent" ref="parent" v-model="input.parent" class="f-input mono" required autocomplete="off"
              spellcheck="false" dir="ltr" placeholder="填写或选择已有目录" :readonly="!native || phase !== 'edit'" />
            <button type="button" class="btn" aria-label="选择父目录" :disabled="!native || phase !== 'edit'" @click="chooseParent">
              <FolderOpen class="ic ic-sm" />选择目录
            </button>
          </div>
        </div>
        <div class="clone-field">
          <label for="clone-folder">文件夹名 <small id="clone-folder-help">可选 · 仅限一级</small></label>
          <input id="clone-folder" v-model="input.folder" class="f-input" autocomplete="off" spellcheck="false"
            aria-label="文件夹名" aria-describedby="clone-folder-help" placeholder="留空则按仓库地址自动命名" :readonly="!native || phase !== 'edit'" />
        </div>
        <p v-if="problem" class="clone-problem" role="alert">{{ problem }}</p>
        <div class="form-footer">
          <button type="button" class="btn" @click="dismiss()">取消</button>
          <button ref="inspectButton" type="submit" class="btn primary" :disabled="phase !== 'edit'">
            {{ phase === 'checking' ? '正在检查…' : '预览克隆' }}
          </button>
        </div>
      </form>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 长主机名和绝对路径允许选取换行，内容不会把窄窗撑宽。 */
.clone-dialog { grid-template-columns:minmax(0,1fr); max-height:calc(100vh - 44px); overflow:auto; }
.clone-title, .clone-directory, .clone-scope, .clone-progress { display:flex; align-items:center; gap:7px; }
.clone-title { padding-right:22px; }
.clone-title .complete { color:var(--ok); }
.clone-description, .clone-dialog p, .clone-paths { margin:0; font-size:12px; line-height:1.6; overflow-wrap:anywhere; }
.clone-description, .clone-scope, .clone-progress, .clone-paths dt { color:var(--ink-2); }
.clone-example, .clone-paths { background:var(--island-alt); border-radius:var(--r-card); border:1px solid var(--line); }
.clone-example { padding:6px 9px; color:var(--ink-2); }
.clone-form, .clone-field { display:grid; grid-template-columns:minmax(0,1fr); gap:12px; }
.clone-field { gap:5px; }
.clone-field label { font-size:12px; font-weight:550; }
.clone-field small { font-size:11px; font-weight:400; color:var(--ink-2); line-height:1.5; }
.clone-field label small { margin-left:4px; }
.clone-field input, .clone-directory .btn { height:31px; }
.clone-field input { border:1px solid var(--line); }
.clone-field input:read-only { color:var(--ink-2); }
.clone-directory .btn { flex:none; }
/* 超长路径只在摘要内滚动，焦点移至返回按钮时仍能看到来源、信任提醒和操作范围。 */
.clone-paths { display:grid; grid-template-columns:auto minmax(0,1fr); gap:7px 16px; padding:11px 13px; max-height:50vh; overflow:auto; }
.clone-paths dd, .clone-warning, .clone-problem { margin:0; user-select:text; white-space:pre-wrap; }
.clone-target { font-weight:600; }
.clone-scope { align-items:flex-start; }
.clone-scope .ic { margin-top:3px; }
.clone-progress:focus { outline:none; }
.clone-warning { color:var(--warn-ink); }
.clone-problem { color:var(--danger-ink); }
.form-footer { margin-top:2px; flex-wrap:wrap; }
</style>
