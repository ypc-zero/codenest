<script setup lang="ts">
import { computed, nextTick, ref } from 'vue'
import { ArrowDownToLine, Cloud, GitCompare, Link2, Plus, RefreshCw, Upload, X } from '@lucide/vue'
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from 'reka-ui'
import { previewGit, type GitRepository } from '@/lib/git'
import type { useGitRemote } from '@/composables/useGitRemote'

/** 状态由工作台持有，弹层即使收起也不丢失正在执行的操作。 */
const props = defineProps<{
  /** 当前检出的分支和工作树，展示真实的作用范围。 */ repository: GitRepository
  /** 工作台当前允许接收操作。 */ active: boolean
  /** 其他写操作或读回时阻止新请求，已开始的获取仍可取消。 */ busy: boolean
  /** 当前分支、远端清单和环境均适合打开关联候选。 */ canLink: boolean
  /** 与当前项目绑定的跟踪查询、预检和取消控制器。 */ state: ReturnType<typeof useGitRemote>
}>()
/** 外层负责刷新工作树和显示独立的上游比较，获取远端选择不影响当前分支的实际上游。 */
const emit = defineEmits<{
  /** 仓库检出信息已过期，需要连同工作树一起刷新。 */ refresh: []
  /** 打开上游独有提交的本机比较。 */ advance: []
  /** 打开本地独有提交的比较，不携带面板中所选的获取目标。 */ push: []
  /** 打开首次发布预览，传递唯一候选或用户明确选择的发布远端。 */ publish: [remote: string]
  /** 可从空选择进入已有上游的候选清单，实际关联前必须另行指定分支。 */ link: [remote?: string]
  /** 只请求打开新建表单，不能沿用面板中为获取或发布选中的名称。 */ add: []
}>()
const {
  opened, tracking, selected, preview, checking, loading, error, problem, summary, label, fetching,
  cancelling, canConfirm, open, close, retry, choose, confirm, cancel, publishRemotes, publishRemote, choosePublish,
} = props.state
/** 每次打开把焦点放在关闭按钮，连续按回车不会启动获取。 */
const dismiss = ref<HTMLButtonElement>()
/** 比较弹窗从临时面板进入。关闭时原按钮已卸载，将焦点交还给仍可见的顶栏触发器。 */
const trigger = ref<HTMLButtonElement>()
/** 从浮层进入比较弹窗时，由弹窗管理键盘焦点，防止退出动画把它抢回云按钮。 */
let openingComparison = false

/** 只向当前可见标签恢复焦点，避免后台标签或正在更新的仓库抢占键盘。 */
function focusTrigger() {
  if (props.active && !props.busy) trigger.value?.focus({ preventScroll: true })
}
defineExpose({ focusTrigger })
/** 顶栏仅放紧凑计数，完整来源与状态留在鼠标和读屏提示中。 */
const tooltip = computed(() => {
  if (fetching.value) return '正在从 ' + selected.value + ' 获取，点击查看或取消'
  return ['远端与上游', tracking.value?.upstream, summary.value, '根据本地记录'].filter(Boolean).join(' · ')
})
/** 双方都有独有提交时，任一可用预览入口都能切换浏览侧，纯本地上游也适用。 */
const diverged = computed(() => !!(tracking.value?.ahead && tracking.value.behind))
/** 不可比较时显示明确信息，分叉或本地跟踪目标缺失时提醒用户。 */
const attention = computed(() => !!error.value || tracking.value?.state === 'gone' || diverged.value)

/** 打开面板不会自动联网，关闭后仍允许从原项目返回执行中的任务。 */
function toggle(value: boolean) {
  if (value) {
    openingComparison = false
    open()
  } else close()
}

/** 下拉框只允许选择原生端识别出的远端名。 */
function change(event: Event) {
  void choose((event.target as HTMLSelectElement).value)
}

/** 检出状态过期时，关闭旧确认并由外层同时刷新工作树和上游。 */
function refresh() {
  close()
  emit('refresh')
}

/** 没有远端或尚无提交时也能配置仓库，原有获取任务必须先结束。 */
function addRemote() {
  if (!opened.value || !props.active || props.busy || !tracking.value || loading.value || fetching.value || error.value) return
  openingComparison = true
  close()
  emit('add')
}

/** 本地分支也可作为上游，但它没有可推送的远端。首次发布另行核对无上游状态。 */
const hasRemoteUpstream = computed(() => !!tracking.value?.upstream && !!tracking.value.upstreamRemote
  && tracking.value.upstreamRemote !== '.')

/** 在工作台内打开独立的离线预览。未设置上游时可以选择创建远端分支或关联已有分支。 */
function compare(direction: 'advance' | 'push' | 'publish' | 'link') {
  if (!opened.value || !props.active || props.busy || fetching.value || loading.value) return
  /** 收起时会清空手选项，须先固定本次请求的发布目标。 */
  const remote = publishRemote.value
  if (direction === 'publish' || direction === 'link') {
    if (direction === 'link' && !props.canLink) return
    if (!publishRemotes.value.length || (direction === 'publish' && !remote)) return
  } else if (tracking.value?.state !== 'tracking') return
  if (direction === 'push' && !hasRemoteUpstream.value) return
  openingComparison = true
  close()
  if (direction === 'publish') emit('publish', remote)
  else if (direction === 'link') emit('link', remote || undefined)
  else if (direction === 'push') emit('push')
  else emit('advance')
}
</script>

<template>
  <PopoverRoot :open="opened" @update:open="toggle">
    <PopoverTrigger as-child>
      <button ref="trigger" class="btn xs remote-trigger" type="button" :class="{ attention }"
        aria-label="远端与上游" :title="tooltip" :aria-description="tooltip" :disabled="!active || (busy && !fetching)">
        <RefreshCw v-if="fetching" class="ic ic-xs animate-spin" />
        <Cloud v-else class="ic ic-xs" />
        <span class="tab-num">{{ fetching ? '获取中' : label }}</span>
      </button>
    </PopoverTrigger>
    <PopoverPortal>
      <PopoverContent as-child align="start" :side-offset="6" :collision-padding="8"
        @open-auto-focus.prevent="nextTick(() => dismiss?.focus())" @close-auto-focus="(!active || openingComparison) && $event.preventDefault()">
        <section class="remote-panel" aria-label="远端与上游详情">
          <header>
            <strong>远端与上游</strong>
            <span class="tag">本地记录</span>
            <button v-if="tracking?.remotes.length && !error" class="btn ghost xs add-remote" type="button"
              :disabled="busy || loading || fetching" @click="addRemote"><Plus class="ic ic-xs" />添加远端…</button>
            <button ref="dismiss" class="btn ghost xs icon" type="button" aria-label="关闭远端面板" @click="close">
              <X class="ic ic-sm" />
            </button>
          </header>
          <div v-if="error" class="remote-message" role="alert">
            <p class="error">{{ error }}</p>
            <button class="btn xs" type="button" :disabled="busy" @click="refresh">刷新仓库</button>
          </div>
          <p v-else-if="!tracking" class="remote-message" role="status">正在读取本地引用…</p>
          <template v-else>
            <div class="remote-status">
              <dl>
                <dt>当前</dt><dd><bdi class="mono">{{ repository.branch }}</bdi></dd>
                <dt>上游</dt><dd><bdi class="mono">{{ tracking.upstream || '—' }}</bdi><span v-if="tracking.upstreamRemote === '.'">（本地分支）</span></dd>
              </dl>
              <p :class="{ attention }">{{ summary }}</p>
              <p v-if="tracking.upstreamRemote && tracking.upstreamRemote !== '.'" class="quiet">按本机已有引用计算，远端可能已有新提交。</p>
              <p v-else-if="tracking.state === 'tracking' && tracking.upstreamRemote === '.'" class="quiet">上游是本地分支，没有可推送的远端目标。</p>
              <div v-if="tracking.state === 'tracking'" class="compare-actions">
                <button class="btn xs compare-upstream" type="button" :disabled="busy || loading || fetching" @click="compare('advance')">
                  <GitCompare class="ic ic-xs" />预览上游
                </button>
                <button v-if="hasRemoteUpstream" class="btn xs compare-push" type="button"
                  :disabled="busy || loading || fetching" @click="compare('push')">
                  <Upload class="ic ic-xs" />预览推送
                </button>
              </div>
              <div v-else-if="publishRemotes.length" class="publish-target">
                <label>
                  <span>发布至</span>
                  <select class="f-select mono" aria-label="选择发布远端" :value="publishRemote"
                    :disabled="busy || loading || fetching" @change="choosePublish(($event.target as HTMLSelectElement).value)">
                    <option v-if="!publishRemote" value="" disabled>请选择远端</option>
                    <option v-for="name in publishRemotes" :key="name" :value="name">{{ name }}</option>
                  </select>
                </label>
                <button class="btn xs compare-publish" type="button" :disabled="busy || loading || fetching || !publishRemote"
                  @click="compare('publish')"><Upload class="ic ic-xs" />预览发布</button>
              </div>
              <template v-if="publishRemotes.length">
                <p class="quiet">发布会新建同名分支，预览不会连接远端。</p>
                <div class="compare-actions">
                  <button class="btn xs link-upstream" type="button" :disabled="!canLink || busy || loading || fetching"
                    @click="compare('link')"><Link2 class="ic ic-xs" />关联已有上游…</button>
                  <span class="quiet">{{ canLink || busy ? '从本机跟踪分支中选择' : '当前分支或环境不支持关联' }}</span>
                </div>
              </template>
              <p v-if="diverged" class="quiet">预览中可切换查看本地独有和上游独有的提交。</p>
            </div>
            <div v-if="!tracking.remotes.length" class="remote-message">
              <p>添加远端只保存本机配置，获取和发布需单独确认。</p>
              <div class="compare-actions">
                <button class="btn xs add-remote" type="button" :disabled="busy || loading || fetching"
                  @click="addRemote"><Plus class="ic ic-xs" />添加远端…</button>
                <button class="btn ghost xs" type="button" :disabled="busy || loading" @click="retry">重新读取</button>
              </div>
            </div>
            <template v-else>
              <div class="remote-target">
                <label>
                  <span>获取自</span>
                  <select class="f-select mono" aria-label="选择获取远端" :value="selected"
                    :disabled="busy || fetching || (loading && !checking)" @change="change">
                    <option v-if="!selected" value="" disabled>选择远端</option>
                    <option v-for="name in tracking.remotes" :key="name" :value="name">{{ name }}</option>
                  </select>
                </label>
                <dl>
                  <dt>工作树</dt><dd class="mono" dir="ltr" :title="repository.root">{{ repository.root }}</dd>
                  <template v-if="preview">
                    <dt>连接</dt><dd>{{ preview.endpoint }}</dd>
                    <dt>范围</dt><dd>{{ preview.scope }}</dd>
                  </template>
                </dl>
                <p v-if="fetching" role="status">{{ cancelling ? '正在取消，稍后核对引用…' : '正在获取，可收起面板继续查看文件。' }}</p>
                <p v-else-if="checking || loading" class="quiet" role="status">正在核对本地配置…</p>
                <p v-else-if="preview" class="quiet">仅更新远端跟踪引用，不合并、不推送，也不清理旧引用。</p>
                <p v-if="problem" class="error" role="alert">{{ problem }}</p>
                <p v-if="previewGit" class="attention">浏览器演示只读，不会连接远端。</p>
              </div>
              <footer>
                <button class="btn xs" type="button" @click="close">{{ fetching ? '收起' : '关闭' }}</button>
                <button v-if="fetching" class="btn xs" type="button" :disabled="cancelling" @click="cancel">取消获取</button>
                <button v-else-if="problem" class="btn xs" type="button" :disabled="busy || loading || checking" @click="retry">重新核对</button>
                <button v-else class="btn xs primary" type="button" :disabled="!canConfirm" @click="confirm">
                  <ArrowDownToLine class="ic ic-xs" />确认获取
                </button>
              </footer>
            </template>
          </template>
        </section>
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>

<style scoped>
/* 顶栏保留本地分支的可读宽度。弹层传送到 body，继承工作台纸面、圆角和阴影。 */
.remote-trigger { flex: none; max-width: 132px; }
.remote-trigger span { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.remote-trigger[data-state="open"] { background: var(--sel-bg); box-shadow: inset 0 0 0 1px var(--line-s); }
.remote-panel {
  width: min(354px, calc(100vw - 16px)); max-height: var(--reka-popover-content-available-height);
  overflow: auto; overscroll-behavior: contain; z-index: 95; color: var(--ink); background: var(--island);
  border-radius: var(--r-card); box-shadow: var(--shadow-lg); font-size: 12px; line-height: 1.55; overflow-wrap: anywhere;
}
.remote-panel header, .remote-panel footer { display: flex; align-items: center; gap: 7px; padding: 7px 11px; }
.remote-panel header .tag { margin-right: auto; }
.remote-panel footer { justify-content: flex-end; background: var(--island-alt); border-top: 1px solid var(--line); }
.remote-status, .remote-target, .remote-message { display: grid; gap: 6px; padding: 10px 11px; border-top: 1px solid var(--line); }
.remote-message { justify-items: start; }
.compare-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; }
.publish-target { display: grid; grid-template-columns: minmax(0, 1fr) auto; align-items: center; gap: 7px; }
.remote-panel p, .remote-panel dl, .remote-panel dd { margin: 0; }
.remote-panel dl, .remote-panel label { display: grid; grid-template-columns: 48px minmax(0, 1fr); gap: 4px 7px; }
.remote-panel label { align-items: center; }
.remote-panel select { min-width: 0; width: 100%; font-size: 12px; }
.remote-panel dd { user-select: text; max-height: 6lh; overflow: auto; }
.remote-panel dt, .remote-panel label span, .quiet { color: var(--ink-2); }
.quiet { font-size: 11.5px; }
.attention { color: var(--warn-ink); }
.error { color: var(--danger-ink); user-select: text; }
</style>
