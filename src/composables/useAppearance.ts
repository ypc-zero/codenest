import { computed, onMounted, onUnmounted, reactive, ref, watch, watchEffect } from 'vue'
import { act, data, notify } from './useWorkspace'
import { storageKey } from '@/lib/storage'

/** 暖纸与冷瓷共享旧配置的 light 模式，曜石对应 dark。 */
export const tones = { paper: '暖纸', porcelain: '冷瓷', obsidian: '曜石' } as const
/** 控制虚拟行高、工具栏与导航间距。 */
export const densities = { compact: '紧凑', dense: '极致' } as const
/** 从外框到标签使用同一组分级圆角。 */
export const radii = { sharp: '锐利', crisp: '利落' } as const
/** 本机视觉偏好独立于可导入导出的工作区快照。 */
const key = storageKey('appearance-v1')
/** 仅接受已知选项，损坏的偏好不会导致应用启动失败。 */
export function parseAppearance(json: string | null) {
  let saved: Record<string, unknown> = {}
  try { saved = JSON.parse(json || '{}') ?? {} } catch { /* 使用默认值 */ }
  return {
    tone: saved.tone === 'porcelain' ? 'porcelain' as const : 'paper' as const,
    density: saved.density === 'dense' ? 'dense' as const : 'compact' as const,
    radius: saved.radius === 'crisp' ? 'crisp' as const : 'sharp' as const,
    collapsed: saved.collapsed === true,
  }
}

/** 浏览器禁止存储时仍允许本次会话调整外观。 */
function readPreferences() {
  try { return parseAppearance(localStorage.getItem(key)) }
  catch { return parseAppearance(null) }
}

/** 顶栏、设置与列表共享的设备偏好。 */
export const appearance = reactive(readPreferences())
/** 独立跟踪操作系统配色变化，手动主题不受影响。 */
const systemDark = ref(false)
/** 当前实际展示的配色，同时供弹窗和顶栏标记选项。 */
export const effectiveTone = computed(() => {
  const theme = data.value.settings.theme
  return theme === 'dark' || (theme === 'system' && systemDark.value) ? 'obsidian' : appearance.tone
})

/** 先保存兼容旧版本的主题设置，失败保留原配色。 */
export async function setTone(tone: keyof typeof tones | 'system'): Promise<boolean> {
  const theme = tone === 'system' ? 'system' : tone === 'obsidian' ? 'dark' : 'light'
  if (data.value.settings.theme !== theme &&
    !await act({ type: 'save_settings', settings: { ...data.value.settings, theme } }, '')) return false
  if (tone === 'paper' || tone === 'porcelain') appearance.tone = tone
  return true
}

/** 在根节点应用变量，让传送到 body 的菜单和模态框也继承主题。 */
export function useAppearance() {
  const media = window.matchMedia('(prefers-color-scheme: dark)')
  /** 每次按系统实际值更新，挂载前也应用一次以减少首屏闪烁。 */
  function sync() { systemDark.value = media.matches }
  sync()
  onMounted(() => media.addEventListener('change', sync))
  onUnmounted(() => media.removeEventListener('change', sync))
  watchEffect(() => {
    const root = document.documentElement
    root.dataset.tone = effectiveTone.value
    root.dataset.radius = appearance.radius
    root.dataset.density = appearance.density
    root.classList.toggle('dark', effectiveTone.value === 'obsidian')
  })
  watch(appearance, value => {
    try { localStorage.setItem(key, JSON.stringify(value)) }
    catch { notify('外观偏好无法保存，当前窗口仍可使用。', true) }
  })
}
