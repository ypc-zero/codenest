<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useVirtualList } from '@vueuse/core'
import type { Project } from '@/lib/types'

/** 每次密度或布局切换时父级按行高重建视口，VueUse 与 CSS 始终使用同一尺寸。 */
const props = defineProps<{ projects: Project[]; cards: boolean; rowHeight: number }>()
/** 视口实际宽度，隐藏总览时忽略归零的尺寸，避免切换 Git 后丢失滚动位置。 */
const width = ref(0)
/** 卡片最小宽度加上间隙，预留两侧内边距和滚动条。 */
const columns = computed(() => props.cards ? Math.max(1, Math.floor((width.value - 20) / 240)) : 1)
/** 以整行为单位虚拟化网格，避免加载大目录时一次创建全部卡片。 */
const rows = computed(() => {
  const items = props.projects
  const count = columns.value
  return Array.from({ length: Math.ceil(items.length / count) }, (_, row) =>
    items.slice(row * count, (row + 1) * count))
})
const { list, containerProps, wrapperProps, scrollTo } = useVirtualList(rows, { itemHeight: props.rowHeight, overscan: 6 })
/** 根据可用宽度改变列数，保留此前视口最上方的项目。 */
const observer = new ResizeObserver(([entry]) => {
  if (entry.contentRect.width) width.value = entry.contentRect.width
})
onMounted(() => {
  if (props.cards && containerProps.ref.value) observer.observe(containerProps.ref.value)
})
onBeforeUnmount(() => observer.disconnect())
watch(columns, (_, previous) => {
  const top = containerProps.ref.value?.scrollTop ?? 0
  scrollTo(Math.floor(Math.floor(top / props.rowHeight) * previous / columns.value))
}, { flush: 'post' })

/** 移动到项目所在行；上下键导航时避免重排已在视口内的条目。 */
function reveal(index: number, force = false) {
  const el = containerProps.ref.value
  if (!el) return
  const row = Math.floor(index / columns.value)
  const first = el.scrollTop / props.rowHeight
  const visible = Math.max(1, Math.floor((el.clientHeight - (props.cards ? 16 : 4)) / props.rowHeight))
  if (force || row < first) scrollTo(row)
  else if (row >= Math.floor(first) + visible) scrollTo(row - visible + 1)
}
defineExpose({ reveal, columns })
</script>

<template>
  <div v-bind="containerProps" :class="cards ? 'grid-scroll' : 'list-scroll'" aria-label="可滚动项目列表">
    <div v-bind="wrapperProps">
      <div v-for="row in list" :key="row.index" :class="{ 'card-line': cards }"
        :style="{ height: rowHeight + 'px', gridTemplateColumns: 'repeat(' + columns + ', minmax(0, 1fr))' }">
        <template v-for="project in row.data" :key="project.id">
          <slot :project="project" />
        </template>
      </div>
    </div>
  </div>
</template>

<style scoped>
/* 行高包含下方间距，防止滚动越往后累积的偏移越大。 */
.card-line { display: grid; gap: var(--tile-gap); padding-bottom: var(--tile-gap); }
</style>
