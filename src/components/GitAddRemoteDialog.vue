<script setup lang="ts">
import { nextTick, ref, watch } from 'vue'
import { Cloud, LoaderCircle, ShieldCheck } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import type { useGitAddRemote } from '@/composables/useGitAddRemote'

/** 控制器由当前工作台持有，弹窗不自行查询项目或调用原生命令。 */
const props = defineProps<{
  /** 本标签独立的输入、预览、确认以及关闭后的焦点恢复入口。 */ state: ReturnType<typeof useGitAddRemote>
}>()
/** 直接绑定控制器的响应式状态，避免为展示复制仓库地址或保存确认令牌。 */
const {
  opened, editing, phase, input, preview, problem, native, demo, originTaken, nameError, addressError, readingRemotes,
  busy, canInspect, canConfirm, close, restoreFocus, inspect, back, confirm,
} = props.state
/** origin 不可用时从名称框开始，避免默认选中任何已有远端。 */
const nameField = ref<HTMLInputElement>()
/** 已有可用名称时可以直接粘贴地址，返回修改时也能重新核对原始输入。 */
const addressField = ref<HTMLInputElement>()
/** 只读演示不需要用户编辑输入，直接聚焦示例预览按钮。 */
const previewButton = ref<HTMLButtonElement>()
/** 进入核对页后把焦点放在可滚动摘要上，连续回车不会触发写入。 */
const summary = ref<HTMLElement>()
/** 写入时由状态文字接收焦点，防止已卸载的按钮继续接收按键。 */
const progress = ref<HTMLElement>()

/** 等待步骤对应的控件挂载，切换项目或关闭后不再抢占键盘焦点。 */
async function focusStep() {
  await nextTick()
  if (!opened.value) return
  if (busy.value) progress.value?.focus()
  else if (preview.value) summary.value?.focus()
  else if (demo) previewButton.value?.focus()
  else if (!editing.value && (!input.remote || nameError.value)) nameField.value?.focus()
  else addressField.value?.focus()
}

/** 过滤长按回车和中文输入法的候选确认，独立确认页没有表单的隐式提交行为。 */
function guardEnter(event: KeyboardEvent) {
  if (event.repeat || event.isComposing || event.keyCode === 229) event.preventDefault()
}

/** 步骤切换可能让第二次点击落到另一个按钮上，仍允许在输入框和摘要中双击选词。 */
function guardRepeatedClick(event: MouseEvent) {
  if (event.detail < 2 || !(event.target instanceof Element) || !event.target.closest('button')) return
  event.preventDefault()
  event.stopPropagation()
  void focusStep()
}

// 打开时由对话框处理自动聚焦，后续仅在步骤确实替换了内容时移动焦点。
watch(phase, step => { if (step !== 'checking') void focusStep() })
</script>

<template>
  <Dialog :open="opened" @update:open="!$event && close()">
    <DialogContent class="add-remote-dialog sm:max-w-xl" :data-phase="phase" :show-close-button="!busy"
      @open-auto-focus.prevent="focusStep" @close-auto-focus.prevent="restoreFocus"
      @escape-key-down="(busy || $event.isComposing) && $event.preventDefault()"
      @interact-outside="busy && $event.preventDefault()"
      @keydown.enter.capture="guardEnter" @click.capture="guardRepeatedClick">
      <DialogHeader>
        <DialogTitle class="add-remote-title">
          <Cloud class="ic" aria-hidden="true" />
          <template v-if="editing">{{ busy ? '正在修改远端地址' : preview ? '确认修改远端地址' : '编辑远端地址' }}</template>
          <template v-else>{{ busy ? '正在添加远端' : preview ? '确认添加远端' : '添加远端' }}</template>
        </DialogTitle>
        <DialogDescription class="add-remote-description">
          <template v-if="editing">仅支持单一地址的普通远端。保存后，所有关联工作树对该远端的获取和推送都会使用新地址。</template>
          <template v-else>只新增远端地址和获取规则。关联工作树共享配置，已有远端保持不变。</template>
        </DialogDescription>
      </DialogHeader>
      <p v-if="demo" class="add-remote-demo" role="status">只读演示，使用固定样例预览，不会写入 Git 配置。</p>

      <form v-if="!preview" id="add-remote-form" class="add-remote-form" autocomplete="off" novalidate @submit.prevent="inspect">
        <div class="add-remote-field">
          <label for="add-remote-name">远端名称</label>
          <input id="add-remote-name" ref="nameField" v-model="input.remote" class="f-input mono" required
            autocomplete="off" autocapitalize="off" spellcheck="false" dir="ltr" placeholder="例如 upstream"
            :readonly="editing || !native || phase !== 'edit'" :aria-invalid="!!nameError" aria-describedby="add-remote-name-help" />
          <small id="add-remote-name-help" :class="{ invalid: nameError }">
            <template v-if="nameError">{{ nameError }}</template>
            <template v-else-if="editing">名称固定，原地址已隐藏。请填写完整的新仓库地址。</template>
            <template v-else-if="originTaken && !input.remote">origin 已存在，请填写新的远端名称。</template>
            <template v-else>仅限单级名称，可用中英文、数字、点号、下划线和横线，不能以点号或横线开头。</template>
          </small>
        </div>
        <div class="add-remote-field">
          <label for="add-remote-address">{{ editing ? '新仓库地址' : '仓库地址' }}</label>
          <input id="add-remote-address" ref="addressField" v-model="input.address" class="f-input mono" required
            autocomplete="off" autocapitalize="off" spellcheck="false" dir="ltr" placeholder="https://git.example.com/team/repo.git"
            :readonly="!native || phase !== 'edit'" :aria-invalid="!!addressError" aria-describedby="add-remote-address-help" />
          <small id="add-remote-address-help" :class="{ invalid: addressError }">
            <template v-if="addressError">{{ addressError }}</template>
            <template v-else>支持 HTTPS、HTTP、SSH、git@host:owner/repo.git 或本机仓库绝对目录。<br />请勿填写 HTTP 账号、口令、令牌或查询参数。</template>
          </small>
        </div>
        <p v-if="problem && !nameError && !addressError" class="invalid" role="alert">{{ problem }}</p>
      </form>

      <dl v-else ref="summary" class="add-remote-summary" tabindex="0" :aria-label="editing ? '远端地址变更摘要' : '将新增的远端配置'">
        <dt>当前工作树</dt><dd class="mono" dir="ltr">{{ preview.root }}</dd>
        <dt>远端名称</dt><dd class="mono" dir="ltr">{{ preview.remote }}</dd>
        <template v-if="'previousEndpoint' in preview">
          <dt>原地址摘要</dt><dd dir="ltr">{{ preview.previousEndpoint }}</dd>
          <dt>新地址摘要</dt><dd dir="ltr">{{ preview.endpoint }}</dd>
          <template v-if="preview.previousEndpoint === preview.endpoint">
            <dt>请核对路径</dt><dd>摘要隐藏了仓库路径。即使摘要相同，也可能指向不同仓库。</dd>
          </template>
        </template>
        <template v-else>
          <dt>地址摘要</dt><dd dir="ltr">{{ preview.endpoint }}</dd>
          <dt>获取规则</dt><dd class="mono" dir="ltr">{{ preview.fetchSpec }}</dd>
        </template>
      </dl>

      <p class="add-remote-scope">
        <ShieldCheck class="ic ic-sm" aria-hidden="true" />
        <span v-if="editing">预检和保存均不联网，只修改本地配置，不改变已有跟踪关系或获取规则。</span>
        <span v-else>不会连接远端、获取、推送或设置上游。保存后可在「远端与上游」手动获取。</span>
      </p>
      <p v-if="busy" ref="progress" class="add-remote-progress" role="status" tabindex="-1">
        <LoaderCircle class="ic ic-sm animate-spin" aria-hidden="true" />正在核对并保存仓库配置…
      </p>
      <div v-else-if="preview" class="form-footer">
        <button type="button" class="btn add-remote-back" @click="back">返回修改</button>
        <button type="button" class="btn primary add-remote-confirm" :disabled="!canConfirm" @click="confirm">{{ editing ? '确认修改' : '确认添加' }}</button>
      </div>
      <div v-else class="form-footer">
        <button type="button" class="btn" @click="close">取消</button>
        <button ref="previewButton" form="add-remote-form" type="submit" class="btn primary add-remote-preview" :disabled="!canInspect">
          {{ readingRemotes ? '正在刷新远端…' : phase === 'checking' ? '正在检查…' : '预览配置' }}
        </button>
      </div>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 复用工作台的纸色、深色和控件圆角，窄屏时只允许内容在弹窗内部滚动。 */
.add-remote-dialog { grid-template-columns:minmax(0,1fr); max-height:calc(100vh - 44px); overflow:auto; }
.add-remote-title, .add-remote-scope, .add-remote-progress { display:flex; gap:7px; align-items:center; }
.add-remote-title { padding-right:24px; }
.add-remote-description, .add-remote-dialog p, .add-remote-summary { margin:0; font-size:12px; line-height:1.55; overflow-wrap:anywhere; }
.add-remote-description, .add-remote-scope, .add-remote-summary dt, .add-remote-demo, .add-remote-progress { color:var(--ink-2); }
.add-remote-demo, .add-remote-summary { background:var(--island-alt); border:1px solid var(--line); border-radius:var(--r-card); }
.add-remote-demo { padding:6px 9px; }
.add-remote-form, .add-remote-field { display:grid; grid-template-columns:minmax(0,1fr); gap:12px; }
.add-remote-field { gap:5px; }
.add-remote-field label { font-size:12px; font-weight:550; }
.add-remote-field input { height:31px; border:1px solid var(--line); }
.add-remote-field input:read-only { color:var(--ink-2); }
.add-remote-field small { color:var(--ink-2); font-size:11px; line-height:1.5; overflow-wrap:anywhere; }
.add-remote-dialog .invalid { color:var(--danger-ink); }
.add-remote-field [aria-invalid="true"] { border-color:var(--danger-ink); }
/* 长根目录、主机和获取规则可以逐行选择，独立限制摘要高度以保留确认操作。 */
.add-remote-summary { display:grid; grid-template-columns:auto minmax(0,1fr); gap:8px 14px; padding:12px; max-height:42vh; overflow:auto; }
.add-remote-summary dd { margin:0; white-space:pre-wrap; user-select:text; }
.add-remote-summary:focus-visible { outline:2px solid var(--focus); outline-offset:1px; }
.add-remote-scope { align-items:flex-start; }
.add-remote-scope .ic { margin-top:3px; }
.add-remote-progress:focus { outline:none; }
.form-footer { flex-wrap:wrap; margin-top:0; }
</style>
