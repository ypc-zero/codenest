import { computed, nextTick, onScopeDispose, reactive, ref, watch, watchEffect, type Ref } from 'vue'

/** 工作台只发布活动仓库是否可用，并可在选中浏览目标后关闭临时面板。 */
export const resourceDock = reactive({
  available: false,
  shown: false,
  overlay: true,
  close: () => {},
})

/** 与项目栏折叠偏好分开保存，仅存用户主动选择的模式和宽度。 */
const key = 'codenest.git-resource-dock.v1'
/** 资源树最小可读宽度、默认宽度和拖动上限，单位为 CSS 像素。 */
export const minimum = 220
const initial = 272
const maximum = 480

/** 工作台为列表与差异预留 820px，使桌面最小宽度 1024px 下也能进入覆盖模式。 */
export function dockLimit(space: number) {
  return Math.min(maximum, Math.floor(space) - 820)
}

/** 旧数据、存储禁用和损坏配置都不能阻塞项目导航。 */
function preferences() {
  try {
    const saved = JSON.parse(localStorage.getItem(key) || 'null')
    return { resources: saved?.resources === true,
      width: Number.isFinite(saved?.width) ? Math.max(minimum, Math.min(maximum, Math.round(saved.width))) : initial }
  } catch { return { resources: false, width: initial } }
}

/** 分离可用空间、临时覆盖和持久偏好，窗口缩放不会写回被裁剪的宽度。 */
export function useGitResourceDock(active: () => string, slot: Ref<HTMLElement | undefined>) {
  const saved = reactive(preferences())
  /** 仅当前标签可打开临时覆盖，切仓后不继承。 */
  const opened = ref(false)
  const trigger = ref<HTMLButtonElement>()
  const limit = ref(0)
  const enabled = computed(() => Boolean(active() && resourceDock.available))
  const narrow = computed(() => limit.value < minimum)
  const width = computed(() => narrow.value ? saved.width : Math.min(saved.width, limit.value))
  const shown = computed(() => enabled.value && (narrow.value ? opened.value : saved.resources))

  /** 等待按钮恢复可见，避免恢复焦点时滚动工作区。 */
  function restore() {
    void nextTick(() => trigger.value?.focus({ preventScroll: true }))
  }
  /** 选中分支、遮罩和 Esc 共用关闭路径，宽窗保持当前模式。 */
  function close() {
    if (!opened.value) return
    opened.value = false
    restore()
  }
  resourceDock.close = close
  watch([active, enabled, narrow], () => { opened.value = false })
  watchEffect(() => {
    resourceDock.overlay = narrow.value
    resourceDock.shown = shown.value
  })
  watch(saved, value => {
    try { localStorage.setItem(key, JSON.stringify(value)) }
    catch { /* 存储不可用时仍保留本次会话的选择。 */ }
  })

  /** 观察网格内容盒，扣除列间距，避免侧栏自身变化反复触发断点。 */
  watch(slot, (element, _, cleanup) => {
    if (!element?.parentElement) return
    const observer = new ResizeObserver(([entry]) => {
      limit.value = dockLimit(entry.contentRect.width - parseFloat(getComputedStyle(entry.target).columnGap))
    })
    observer.observe(element.parentElement)
    cleanup(() => observer.disconnect())
  }, { immediate: true, flush: 'post' })
  onScopeDispose(() => {
    resourceDock.shown = false
    resourceDock.close = () => {}
  })

  /** 主动选择才写模式。窄窗打开只是临时查看，选择项目则明确恢复项目导航。 */
  function select(resources: boolean) {
    if (resources && narrow.value) opened.value = true
    else {
      saved.resources = resources
      if (opened.value) close()
      else if (!resources) restore()
    }
  }
  /** 双击恢复默认偏好，即使当前窗口仅能容纳较小宽度。 */
  function resize(value?: number) {
    saved.width = value === undefined ? initial : Math.max(minimum, Math.min(limit.value, Math.round(value)))
  }
  return { enabled, narrow, shown, width, limit, trigger, select, resize, restore }
}
