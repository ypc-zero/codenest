import { beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { previewData } from '@/lib/preview'
import { appearance, effectiveTone, parseAppearance, setTone } from './useAppearance'
import { data, notice } from './useWorkspace'

// 模拟桌面保存结果，验证外观偏好不会改变旧版配置字段。
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))

describe('工作台视觉偏好', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    data.value = previewData()
    notice.value = null
    Object.assign(appearance, parseAppearance(null))
  })

  it('损坏与未知的设置回落到暖纸、紧凑、锐利和完整侧栏', () => {
    const defaults = { tone: 'paper', density: 'compact', radius: 'sharp', collapsed: false }
    expect(parseAppearance('{')).toEqual(defaults)
    expect(parseAppearance('{"tone":"dark","collapsed":"false","density":"large"}')).toEqual(defaults)
    const valid = { tone: 'porcelain', density: 'dense', radius: 'crisp', collapsed: true }
    expect(parseAppearance(JSON.stringify(valid))).toEqual(valid)
  })

  it('冷瓷只向桌面保存 light，保留工具与刷新选项', async () => {
    const next = previewData()
    next.settings.theme = 'light'
    vi.mocked(invoke).mockResolvedValueOnce(next)
    expect(await setTone('porcelain')).toBe(true)
    expect(invoke).toHaveBeenCalledWith('apply_action', { action: { type: 'save_settings', settings: next.settings } })
    expect(effectiveTone.value).toBe('porcelain')
    data.value.settings.theme = 'dark'
    expect(effectiveTone.value).toBe('obsidian')
    data.value.settings.theme = 'light'
    expect(effectiveTone.value).toBe('porcelain')
  })

  it('数据库写入失败时保留原配色', async () => {
    vi.mocked(invoke).mockRejectedValueOnce('写入失败')
    expect(await setTone('porcelain')).toBe(false)
    expect(appearance.tone).toBe('paper')
    expect(data.value.settings.theme).toBe('system')
    expect(notice.value?.error).toBe(true)
  })
})
