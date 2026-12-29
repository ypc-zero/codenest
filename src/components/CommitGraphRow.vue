<script setup lang="ts">
import { computed } from 'vue'
import { commitGraphWidth, graphLaneWidth, type CommitGraphLine, type CommitGraphRow } from '@/lib/commitGraph'

/** 单行图形采用整列统一的宽度；单独绘制时也可只传本行布局。 */
const props = defineProps<{ row: CommitGraphRow; laneCount?: number }>()
/** SVG 逻辑高度，节点位于正中；根据列表行的实际高度等比纵向拉伸。 */
const rowHeight = 48
/** 颜色编号可循环复用，拓扑关系同时通过节点形状、连线及辅助名称表达。 */
const colorCount = 6
/** 列宽始终能容纳当前行的全部车道。 */
const width = computed(() => commitGraphWidth(Math.max(props.row.laneCount, props.laneCount ?? 0)))
/** 为读屏工具提供不依赖颜色的节点类型。 */
const description = computed(() => {
  if (props.row.parentCount === 0) return '根提交'
  if (props.row.parentCount === 1) return '普通提交，一个父提交'
  return `合并提交，${props.row.parentCount} 个父提交`
})

/** 计算车道中心横坐标。所有行使用同一原点，换页或加宽图形列时坐标保持一致。 */
function trackX(lane: number): number {
  return (lane + 0.5) * graphLaneWidth
}

/** 穿行的车道只在节点下半行换列，交叉处不经过节点圆心；边缘处方向始终垂直。 */
function trackPath(line: CommitGraphLine): string {
  const from = trackX(line.from)
  const to = trackX(line.to)
  const middle = rowHeight / 2
  if (line.part === 'incoming') return `M${from} 0 V${middle}`
  const start = line.part === 'through' ? `M${from} 0 V${middle}` : `M${from} ${middle}`
  if (from === to) return `${start} V${rowHeight}`
  const bend = middle * 1.5
  return `${start} C${from} ${bend} ${to} ${bend} ${to} ${rowHeight}`
}
</script>

<template>
  <svg class="commit-graph-row" :width="width" height="100%" :viewBox="`0 0 ${width} ${rowHeight}`"
    preserveAspectRatio="none" role="img" :aria-label="description" focusable="false">
    <g v-for="(line, index) in row.lines" :key="index" :class="`track-${line.color % colorCount}`">
      <path :d="trackPath(line)" fill="none" stroke="currentColor" stroke-width="2" />
    </g>
    <g :class="`track-${row.color % colorCount}`">
      <circle :cx="trackX(row.lane)" :cy="rowHeight / 2" :r="row.parentCount > 1 ? 5 : 3.8" fill="currentColor" />
      <circle v-if="row.parentCount > 1" :cx="trackX(row.lane)" :cy="rowHeight / 2" r="2.4" fill="var(--background)" />
    </g>
  </svg>
</template>

<style scoped>
/* 六种颜色在当前工作台的浅色与深色背景上均保留可见轮廓。 */
.commit-graph-row { display: block; align-self: stretch; flex-shrink: 0; pointer-events: none; }
.track-0 { color: var(--primary); }
.track-1 { color: #15805b; }
.track-2 { color: #9055b3; }
.track-3 { color: #a36412; }
.track-4 { color: #ae4969; }
.track-5 { color: #16778b; }
:global(.dark) .track-1 { color: #60cba4; }
:global(.dark) .track-2 { color: #c39ae6; }
:global(.dark) .track-3 { color: #e1ab62; }
:global(.dark) .track-4 { color: #e98ca9; }
:global(.dark) .track-5 { color: #64c8d8; }
</style>
