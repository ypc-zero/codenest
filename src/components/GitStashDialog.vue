<script setup lang="ts">
import { computed, nextTick, ref, watch } from 'vue'
import { Archive } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import GitDiffPreview from './GitDiffPreview.vue'
import { useGitStash } from '@/composables/useGitStash'
import type { GitRepository } from '@/lib/git'
import type { StashRequest, StashTarget } from '@/lib/gitStash'

/** 工作台提供一次性快照，弹窗不直接写入，也不借用当前历史或改动页的选中状态。 */
const props = defineProps<{ projectId: string; repo: GitRepository; target: StashTarget }>()
const emit = defineEmits<{ close: []; apply: [request: StashRequest] }>()
const { entry, choices, paths, message, restoreIndex, files, selected, diff, diffError, reading, loading,
  problem, pending, reviewPaths, resolution, clean, canWrite, select, inspect, review, consume } = useGitStash(props.projectId, props.repo, props.target)
/** 文案明确显示两层之差，避免将未暂存内容误认为已暂存的版本。 */
const layers = { staged: '已暂存', unstaged: '未暂存', untracked: '未跟踪' } as const
/** 每一种写入都有独立的最终确认动作。 */
const titles = { save: '确认搁置', apply: '确认应用', pop: '确认应用后删除', drop: '确认删除搁置', resolve: '确认暂存' } as const
const heading = computed(() => pending.value ? titles[pending.value.action] : entry ? '搁置详情'
  : props.target.kind === 'save' ? '搁置改动' : '核对冲突文件')
const back = ref<HTMLButtonElement>()
const input = ref<HTMLInputElement>()

/** 进入确认页聚焦安全按钮，禁止回车直接跨越步骤。 */
async function focusSafe() {
  await nextTick()
  if (input.value) input.value.focus()
  else back.value?.focus()
}
watch(pending, focusSafe)

/** 避免双击跨页时落在确认按钮上，保留文本选择与输入法行为。 */
function confirm(event: MouseEvent) {
  if (event.detail > 1) return
  const request = consume()
  if (request) emit('apply', request)
}
</script>

<template>
  <Dialog :open="true" @update:open="!$event && emit('close')">
    <DialogContent class="stash-dialog" :class="{ wide: entry && !pending }"
      @open-auto-focus.prevent="focusSafe" @escape-key-down="$event.isComposing && $event.preventDefault()"
      @keydown.enter.capture="($event.repeat || $event.isComposing || $event.keyCode === 229) && $event.preventDefault()">
      <DialogHeader>
        <DialogTitle class="stash-title"><Archive class="ic ic-sm" /> {{ heading }}</DialogTitle>
        <DialogDescription v-if="entry" class="stash-heading">
          <bdi>{{ entry.subject }}</bdi>
          <code>stash@{{ '{' + entry.index + '}' }} · {{ entry.oid }} · {{ entry.date }}</code>
        </DialogDescription>
        <DialogDescription v-else-if="target.kind === 'save'">选中的文件将从当前工作树移入本地搁置，同一文件的已暂存和未暂存改动一起保存。</DialogDescription>
        <DialogDescription v-else>仅暂存当前磁盘上的处理结果，不创建提交，不删除原搁置。</DialogDescription>
      </DialogHeader>

      <template v-if="pending">
        <div class="review">
          <p>当前工作树 <bdi class="mono">{{ repo.root }}</bdi></p>
          <template v-if="pending.action === 'save'">
            <strong>{{ pending.message || '使用默认说明' }} · {{ reviewPaths.length }} 个路径</strong>
            <ul class="paths"><li v-for="path in reviewPaths" :key="path"><bdi class="mono">{{ path }}</bdi></li></ul>
            <p>搁置记录与关联工作树共享。确认后请等待工作区刷新。</p>
          </template>
          <template v-else-if="pending.action === 'resolve'">
            <bdi class="mono">{{ pending.path }}</bdi>
            <strong>{{ resolution?.deleted ? '确认按删除处理此文件' : resolution?.binary ? '确认保留当前二进制文件' : '确认使用当前文件内容' }}</strong>
            <p>请先在编辑器核对并保存全部修改。暂存后该路径将不再显示为未解决。</p>
          </template>
          <p v-else-if="pending.action === 'drop'">删除后，所有关联工作树都将失去这条记录。当前文件不会改变。请确认不再需要其中的改动。</p>
          <template v-else>
            <p>将改动应用到 <bdi class="mono">{{ repo.branch }}</bdi>。{{ pending.restoreIndex ? '同时尝试恢复原暂存状态。' : '不要求还原原来的暂存状态。' }}</p>
            <strong>{{ pending.action === 'pop' ? '成功应用后删除这条共享记录。' : '保留这条搁置记录。' }}</strong>
            <p>发生冲突时原记录会保留。部分改动可能已经写入，请先在改动页核对。</p>
          </template>
        </div>
        <div class="form-footer">
          <button ref="back" type="button" class="btn" @click="pending.action === 'resolve' ? emit('close') : pending = undefined">{{ pending.action === 'resolve' ? '取消' : '返回' }}</button>
          <button type="button" class="btn stash-confirm" :class="pending.action === 'drop' ? 'danger' : 'primary'" @click="confirm">{{ titles[pending.action] }}</button>
        </div>
      </template>
      <template v-else>
        <template v-if="target.kind === 'save'">
          <label for="stash-message">说明（可选）</label>
          <input id="stash-message" ref="input" v-model="message" class="f-input" placeholder="例如 导航改版进度" maxlength="160" :disabled="loading" />
          <div class="selection">
            <strong>已选 {{ paths.length }} / {{ choices.length }}</strong>
            <button class="btn ghost xs" type="button" :disabled="loading" @click="paths = choices.map(item => item.path)">全选（含未跟踪）</button>
            <button class="btn ghost xs" type="button" :disabled="loading" @click="paths = []">清空选择</button>
          </div>
          <div class="paths" role="group" aria-label="搁置文件">
            <label v-for="row in choices" :key="row.path">
              <input v-model="paths" type="checkbox" :value="row.path" :disabled="loading" />
              <bdi>{{ row.original ? row.original + ' → ' : '' }}{{ row.path }}</bdi>
              <small>{{ [...row.layers].map(layer => layers[layer]).join(' · ') }}</small>
            </label>
          </div>
        </template>
        <div v-else-if="entry && !problem && !loading" class="stash-content">
          <div class="files" role="group" aria-label="搁置中的改动">
            <p v-if="!files.length">没有文件改动</p>
            <button v-for="item in files" :key="item.layer + ':' + item.path" type="button"
              :aria-pressed="selected === item" :title="item.path" @click="select(item)">
              <small>{{ layers[item.layer] }} · {{ item.status }}</small>
              <bdi>{{ item.originalPath ? item.originalPath + ' → ' : '' }}{{ item.path }}</bdi>
            </button>
          </div>
          <div class="preview">
            <p v-if="reading" role="status">正在读取差异…</p>
            <p v-else-if="diffError" role="alert">{{ diffError }}</p>
            <GitDiffPreview v-else-if="diff" :diff="diff" />
          </div>
        </div>
        <p v-if="loading" role="status">正在核对搁置与工作树…</p>
        <p v-if="problem" role="alert">{{ problem }}</p>
        <template v-if="entry && !loading && !problem">
          <label v-if="clean" class="selection"><input v-model="restoreIndex" type="checkbox" />同时恢复原暂存状态</label>
          <p v-else>{{ canWrite ? '请先处理当前改动，再应用搁置。' : '当前工作树只允许查看。' }}</p>
        </template>
        <div class="form-footer">
          <button ref="back" class="btn" type="button" @click="emit('close')">关闭</button>
          <button v-if="target.kind === 'save'" type="button" class="btn primary stash-preview" :disabled="!paths.length || loading || !canWrite" @click="inspect">预览搁置</button>
          <button v-else-if="problem" class="btn" type="button" @click="inspect">重新核对</button>
          <template v-else-if="entry && !loading">
            <button type="button" class="btn danger" :disabled="!canWrite" @click="review('drop')">删除…</button>
            <button type="button" class="btn" :disabled="!clean" @click="review('pop')">应用后删除…</button>
            <button type="button" class="btn primary" :disabled="!clean" @click="review('apply')">应用…</button>
          </template>
        </div>
      </template>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* DialogContent 由 Portal 挂在 body 下，尺寸与标题样式需限定到实际传送后的节点。 */
:global(.stash-dialog[data-slot="dialog-content"]) { display: flex; flex-direction: column; width: min(540px, calc(100vw - 32px)); max-width: none; max-height: calc(100vh - 40px); gap: 12px; overflow: auto; font-size: 13px; overflow-wrap: anywhere; }
:global(.stash-dialog.wide[data-slot="dialog-content"]) { width: min(940px, calc(100vw - 32px)); }
:global(.stash-dialog .stash-title) { display: flex; gap: 7px; align-items: center; }
:global(.stash-dialog .stash-heading), .review { display: grid; gap: 7px; user-select: text; }
:global(.stash-dialog .stash-heading) { max-height: 16vh; overflow: auto; }
:global(.stash-dialog .stash-heading code), small { font-size: 11px; color: var(--ink-2); }
.selection, .paths label { display: flex; align-items: center; gap: 8px; }
.selection strong, .paths bdi { flex: 1; }
.paths, .files { overflow: auto; overscroll-behavior: contain; }
.paths, .stash-content { border: 1px solid var(--line); border-radius: var(--r-ctl); }
.paths { min-height: 42px; max-height: 38vh; padding: 5px; }
.paths label, .paths li { padding: 5px; }
.paths label:hover, .files button:hover { background: var(--hover-s); }
.paths small { flex: none; }
.stash-content { display: grid; grid-template-columns: minmax(160px, 29%) minmax(0,1fr); min-height: 174px; height: min(52vh,480px); }
.files { border-right: 1px solid var(--line); padding: 5px; }
.files button { display: grid; gap: 3px; padding: 7px; text-align: left; width: 100%; border-radius: var(--r-ctl); }
.files button[aria-pressed="true"] { background: var(--sel-bg); }
.preview { display: flex; min-width: 0; min-height: 0; flex-direction: column; overflow: auto; }
.preview p { padding: 14px; }
.form-footer { flex-wrap: wrap; }
[role="alert"] { color: var(--danger-ink); }
@media (max-width: 660px) {
  .stash-content { grid-template-columns: 1fr; grid-template-rows: 35% minmax(0,1fr); }
  .files { border-right: 0; border-bottom: 1px solid var(--line); }
}
</style>
