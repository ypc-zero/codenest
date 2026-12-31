<script setup lang="ts">
import { computed } from 'vue'
import type { MergePanel } from '@/composables/useGitAdvance'
import type { AdvancePreview } from '@/lib/gitAdvance'

/** 端点由弹窗上方的固定快照展示，等待和错误状态也沿用同一工作树与合入方向。 */
const props = defineProps<{
  /** 打开预览时的上游快照，不随用户选择的单次提交或父提交变化。 */ view: AdvancePreview
  /** 只读模拟的当前阶段，只有通过端点校验后才可访问路径。 */ panel: MergePanel
}>()
/** 请求失败或重试过程中不保留旧的路径、计数和冲突判断。 */
const result = computed(() => props.panel.status === 'ready' ? props.panel.result : null)
/** 路径类型完全由判定结果决定，冲突清单可能为空，也不能混入单侧比较文件。 */
const pathLabel = computed(() => result.value?.outcome === 'clean' ? '相对 HEAD 的预计净变动' : '冲突路径')
</script>

<template>
  <section class="merge-preview" aria-label="合并预检" tabindex="0">
    <h3>合并预检</h3>
    <p>将{{ view.comparison.reference ? '所选分支' : '固定上游' }} <bdi class="mono">{{ view.upstream }}</bdi> 并入当前分支
      <bdi class="mono">{{ view.branch }}</bdi>。仅在本机模拟，不写入仓库、工作树或暂存区。</p>
    <p class="root">工作树 <bdi class="mono" dir="ltr">{{ view.root }}</bdi></p>
    <div v-if="panel.status === 'loading'" class="verdict" role="status">
      <strong>正在模拟合并…</strong>
      <p>取消显示后将忽略本次结果，后台会自动回收临时对象。</p>
    </div>
    <div v-else-if="panel.status === 'error'" class="verdict failed" role="alert">
      <strong>合并预检失败，无法判断是否有冲突</strong>
      <p>{{ panel.message }}</p>
    </div>
    <template v-else-if="result">
      <div class="verdict" :class="result.outcome" role="status">
        <strong v-if="result.outcome === 'clean'">预计无冲突</strong>
        <strong v-else-if="result.outcome === 'conflict'">预计有冲突</strong>
        <strong v-else>预检受阻，无法判断是否有冲突</strong>
        <p v-if="result.reason">{{ result.reason }}</p>
        <p v-else-if="result.outcome === 'blocked'">请核对工作树和{{ view.comparison.reference ? '所选分支' : '上游' }}状态后重新预览。</p>
        <p v-if="result.truncated">路径清单已截断，仅显示部分结果。</p>
        <p v-else-if="!result.paths.length && result.outcome === 'conflict'">Git 未列出具体冲突路径，仍判定为冲突。</p>
        <p v-else-if="!result.paths.length && result.outcome === 'clean'">相对 HEAD 预计没有文件净变动。</p>
      </div>
      <template v-if="result.paths.length">
        <h4>{{ pathLabel }} <span class="tab-num">{{ result.truncated ? '已显示 ' : '共 ' }}{{ result.paths.length }} 条</span></h4>
        <ul :aria-label="pathLabel">
          <li v-for="(path, index) in result.paths" :key="index"><bdi class="mono" dir="ltr">{{ path }}</bdi></li>
        </ul>
      </template>
    </template>
  </section>
</template>

<style scoped>
/* 只让结果区滚动，固定端点和返回入口留在弹窗上方。长分支、中文路径和空白均保留原文。 */
.merge-preview {
  flex: 1; min-height: 0; overflow: auto; padding: 12px 15px; border-top: 1px solid var(--line);
  user-select: text; overflow-wrap: anywhere; white-space: normal;
}
.merge-preview:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
h3, h4 { font-weight: 600; margin-bottom: 4px; }
h3 { font-size: 14px; }
h4 { margin-top: 12px; }
.mono, .verdict p { white-space: pre-wrap; }
.root, .tab-num { color: var(--ink-2); }
.root { margin-top: 3px; }
.tab-num { margin-left: 6px; font-weight: 400; }
.verdict { background: var(--island-alt); margin-top: 12px; padding: 9px 12px; border-radius: var(--r-ctl); }
.clean { color: var(--st-a-ink); background: var(--st-a-bg); }
.conflict, .blocked { color: var(--warn-ink); background: var(--warn-bg); }
.failed { color: var(--danger-ink); background: var(--danger-bg); }
li { padding: 5px 0; border-top: 1px solid var(--line); }
@media (max-height: 570px), (max-width: 640px) {
  .merge-preview { min-height: 260px; padding-inline: 12px; }
}
</style>
