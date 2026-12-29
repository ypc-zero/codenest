<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, ref, watch } from 'vue'
import { Check, ChevronDown, ChevronRight, GitBranch, LockKeyhole, Plus, Search, X } from '@lucide/vue'
import { PopoverContent, PopoverPortal, PopoverRoot, PopoverTrigger } from 'reka-ui'
import { previewGit } from '@/lib/git'
import { useGitBranches, type BranchMenuProps } from '@/composables/useGitBranches'

/** 工作台提供实际检出状态和写入入口，面板只负责读取、选择和确认。 */
const props = defineProps<BranchMenuProps>()
/** 所有待确认目标仅在本次打开期间有效，切换工作台时同步销毁。 */
const {
  visible, enabled, loading, error, query, filtered, headLabel, summary, blockedReason,
  choice, newName, invalidName, canConfirm, isCurrent, load, close, choose, back, confirm,
} = useGitBranches(props)

/** 搜索框与名称框分开持有，避免过渡期间误把筛选文字当成新分支名称。 */
const search = ref<HTMLInputElement>()
const nameInput = ref<HTMLInputElement>()
/** 切换现有分支时先聚焦返回按钮，连续按回车不会直接写入。 */
const cancel = ref<HTMLButtonElement>()
/** 在当前面板内定位可操作行，避免触及其他保活标签。 */
const list = ref<HTMLElement>()
/** 先渲染一批行，筛选始终覆盖所有本地分支。 */
const pageSize = 80
/** 切换筛选条件及重新打开时，回到第一批结果。 */
const limit = ref(pageSize)
/** 只有视图按批截取结果，选择和重名校验始终以完整快照为准。 */
const rows = computed(() => filtered.value.slice(0, limit.value))

/** 每次从顶栏打开都重读分支，关闭和卸载同时使在途请求失效。 */
function toggle(open: boolean) {
  if (open) void load()
  else close()
}

/** 只在当前面板仍可见时转移焦点，防止切到其他标签后异步夺回焦点。 */
function focusPanel() {
  if (!visible.value || !enabled.value) return
  if (choice.value === 'create') nameInput.value?.focus()
  else if (choice.value) cancel.value?.focus()
  else search.value?.focus()
}

/** 在搜索框和可切换分支间用方向键移动，输入法选择候选时保留原键盘事件。 */
function navigate(event: KeyboardEvent) {
  if (event.isComposing || (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') || !list.value) return
  const buttons = Array.from(list.value.querySelectorAll<HTMLButtonElement>('button:enabled'))
  if (!buttons.length) return
  event.preventDefault()
  const current = buttons.indexOf(event.target as HTMLButtonElement)
  const index = current < 0 ? (event.key === 'ArrowDown' ? 0 : buttons.length - 1)
    : current + (event.key === 'ArrowDown' ? 1 : -1)
  const next = buttons[index] ?? search.value
  next?.focus({ preventScroll: true })
  next?.scrollIntoView({ block: 'nearest' })
}

/** 工作树已被外部工具改动时，旧令牌不能重用。收起菜单并请求当前工作台刷新快照。 */
const emit = defineEmits<{ refresh: [] }>()
/** 刷新后用户需要重新选择目标，旧列表中的确认不能跨快照生效。 */
function refreshRepository() {
  close()
  emit('refresh')
}

watch([query, visible], () => {
  limit.value = pageSize
  if (list.value) list.value.scrollTop = 0
})
watch(choice, focusPanel, { flush: 'post' })
onBeforeUnmount(close)
</script>

<template>
  <PopoverRoot :open="visible" @update:open="toggle">
    <PopoverTrigger as-child>
      <button class="btn xs branch" type="button" :disabled="!enabled"
        :title="'管理本地分支 · ' + headLabel" :aria-label="'管理本地分支，当前为 ' + headLabel">
        <GitBranch class="ic ic-xs" /><span class="mono">{{ headLabel }}</span><ChevronDown class="ic ic-xs" />
      </button>
    </PopoverTrigger>
    <PopoverPortal>
      <PopoverContent as-child align="start" :side-offset="6" :collision-padding="8"
        @open-auto-focus.prevent="nextTick(focusPanel)" @close-auto-focus="!enabled && $event.preventDefault()"
        @escape-key-down="$event.isComposing && $event.preventDefault()">
        <div class="branch-panel">
          <div class="branch-heading">
            <strong>{{ !choice ? '本地分支' : choice === 'create' ? '新建本地分支' : '切换本地分支' }}</strong>
            <span v-if="previewGit" class="tag warn">只读演示</span>
            <button type="button" class="btn ghost xs icon" aria-label="关闭分支面板" @click="close">
              <X class="ic ic-sm" />
            </button>
          </div>

          <div class="branch-info">
            <p>当前 <bdi class="mono" :title="headLabel">{{ headLabel }}</bdi></p>
            <p class="tab-num">{{ summary }}</p>
            <p v-if="repository.headState === 'detached' && !blockedReason" class="warning">
              要保留分离 HEAD 上的提交，可先从此处新建分支。
            </p>
          </div>
          <p v-if="blockedReason" class="message warning" role="status">{{ blockedReason }}</p>

          <template v-if="!choice">
            <div class="branch-tools">
              <label class="search-box">
                <Search class="ic ic-xs" />
                <input ref="search" v-model="query" type="text" placeholder="筛选本地分支" aria-label="筛选本地分支"
                  autocomplete="off" spellcheck="false" @keydown="navigate" />
              </label>
              <button type="button" class="btn xs" :disabled="loading || !!error || !!blockedReason" @click="choose('create')">
                <Plus class="ic ic-xs" />新建分支
              </button>
            </div>
            <p v-if="loading" role="status" class="message">正在读取本地分支…</p>
            <div v-else-if="error" role="alert" class="message error">
              <p>{{ error }}</p>
              <button type="button" class="btn xs" @click="refreshRepository">刷新仓库</button>
            </div>
            <p v-else-if="!rows.length" class="message" role="status">
              {{ query.trim() ? '没有匹配的本地分支。' : '暂无本地分支。' }}
            </p>
            <div v-else ref="list" class="branch-list" role="group" aria-label="本地分支列表" @keydown="navigate">
              <button v-for="item in rows" :key="item.name" type="button" class="branch-row"
                :disabled="!!blockedReason || isCurrent(item) || item.worktreePath !== null"
                :aria-current="isCurrent(item) ? 'true' : undefined"
                :title="[item.name, item.oid, item.worktreePath].filter(Boolean).join('\n')" @click="choose(item)">
                <Check v-if="isCurrent(item)" class="ic ic-sm current" />
                <LockKeyhole v-else-if="item.worktreePath !== null" class="ic ic-xs" />
                <GitBranch v-else class="ic ic-xs" />
                <span class="branch-data">
                  <bdi class="mono">{{ item.name }}</bdi>
                  <small v-if="!isCurrent(item) && item.worktreePath !== null" class="worktree-tail">
                    <bdi dir="ltr">{{ item.worktreePath }}</bdi>
                  </small>
                </span>
                <span class="mono oid">{{ item.oid.slice(0, 8) }}</span>
                <span v-if="isCurrent(item)" class="tag current">当前</span>
                <span v-else-if="item.worktreePath !== null" class="tag warn">其他工作树占用</span>
                <ChevronRight v-else-if="!blockedReason" class="ic ic-xs" />
              </button>
              <button v-if="filtered.length > limit" type="button" class="btn xs ghost" @click="limit += pageSize">
                再显示 {{ Math.min(pageSize, filtered.length - limit) }} 个分支
              </button>
            </div>
          </template>

          <template v-else>
            <div class="confirmation">
              <p>操作范围为整个工作树</p>
              <p class="mono worktree-root" dir="ltr">{{ repository.root }}</p>
              <template v-if="choice === 'create'">
                <label :for="'new-local-branch-' + projectId">新分支名称</label>
                <input :id="'new-local-branch-' + projectId" ref="nameInput" v-model="newName" class="f-input mono"
                  placeholder="新分支名称" autocomplete="off" spellcheck="false"
                  :aria-invalid="!!newName && !!invalidName" :aria-describedby="'branch-name-hint-' + projectId" />
                <p :id="'branch-name-hint-' + projectId" :class="{ error: newName && invalidName }" aria-live="polite">
                  {{ newName && invalidName ? invalidName : '从当前提交创建，完成后切换到新分支。' }}
                </p>
              </template>
              <template v-else>
                <p>切换到 <bdi class="mono">{{ choice.name }}</bdi></p>
                <p class="mono oid" :title="choice.oid">{{ choice.oid }}</p>
              </template>
              <p v-if="repository.changes.length" class="warning">
                将尝试保留本地改动。若切换会覆盖改动，Git 将拒绝操作。
              </p>
              <p v-if="previewGit">演示模式下无法写入仓库。</p>
            </div>
            <div class="branch-actions">
              <button ref="cancel" type="button" class="btn xs" @click="back">返回列表</button>
              <button type="button" class="btn xs primary" :disabled="!canConfirm" @click="confirm">
                {{ choice === 'create' ? '新建并切换' : '确认切换' }}
              </button>
            </div>
          </template>
        </div>
      </PopoverContent>
    </PopoverPortal>
  </PopoverRoot>
</template>

<style scoped>
/* 触发器直接参与原顶栏的弹性布局，长分支不能挤掉右侧视图按钮。 */
.branch { min-width: 0; max-width: 50%; }
.branch span, .branch-data > * { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.branch[data-state="open"] { background: var(--sel-bg); box-shadow: inset 0 0 0 1px var(--line-s); }
/* 浮层传送到 body，沿用全局主题，在短窗口内先滚动列表，再允许整块内容滚动。 */
.branch-panel {
  width: min(360px, calc(100vw - 16px)); max-height: var(--reka-popover-content-available-height);
  display: flex; flex-direction: column; overflow: auto; overscroll-behavior: contain; z-index: 95;
  background: var(--island); color: var(--ink); border-radius: var(--r-card); box-shadow: var(--shadow-lg);
  font-size: 12px; overflow-wrap: anywhere;
}
.branch-panel > * { flex: none; }
.branch-panel p { margin: 0; }
.branch-heading, .branch-tools, .branch-actions { display: flex; align-items: center; gap: 7px; padding: 7px 10px; }
.branch-heading { padding-bottom: 4px; }
.branch-heading button { margin-left: auto; }
.branch-info { padding: 0 10px 8px; font-size: 11px; border-bottom: 1px solid var(--line); }
/* 最多展示完整的三行，极长名称可以滚动查看，避免留下半行文字。 */
.branch-info p:first-child { line-height: 16px; max-height: 48px; overflow: auto; }
.branch-info, .message, .confirmation, .oid, .branch-data small { color: var(--ink-2); }
.branch-panel bdi { color: var(--ink); }
/* 目录通常共享很长的前缀。只在左侧省略，保留末尾的工作树名，行标题仍提供完整路径。 */
.worktree-tail { direction: rtl; text-align: left; }
.worktree-tail bdi { color: inherit; }
.worktree-root { max-height: 4.5em; overflow: auto; color: var(--ink); }
.branch-info p + p { margin-top: 3px; }
.branch-tools .search-box { min-width: 0; flex: 1; }
.message { padding: 9px 10px; }
.message button { margin-top: 6px; }
.error { color: var(--danger-ink); }
.warning { color: var(--warn-ink); }
.message.warning { background: var(--warn-bg); }
.branch-panel .branch-list {
  display: grid; grid-template-columns: minmax(0, 1fr); flex: 0 1 auto;
  min-height: 44px; max-height: 280px; overflow: auto; padding: 0 4px 4px;
}
.branch-row {
  display: flex; gap: 7px; align-items: center; text-align: left; min-width: 0;
  padding: 6px; border-radius: var(--r-ctl); color: var(--ink-2);
}
.branch-row:enabled:hover { background: var(--hover-s); }
.branch-row:focus-visible { outline-offset: -2px; }
.branch-row:disabled { opacity: 1; cursor: default; }
.branch-row[aria-current] { background: var(--island-alt); }
.branch-data { display: grid; min-width: 0; flex: 1; }
.oid, .branch-data small { font-size: 10.8px; }
.current { color: var(--ok); }
.confirmation { display: grid; gap: 6px; padding: 10px; font-size: 11.5px; }
.confirmation .mono { user-select: text; }
.branch-actions { justify-content: flex-end; border-top: 1px solid var(--line); background: var(--island-alt); }
@media (max-width: 310px) {
  .branch-row .oid { display: none; }
  .branch-tools, .branch-actions { flex-wrap: wrap; }
}
</style>
