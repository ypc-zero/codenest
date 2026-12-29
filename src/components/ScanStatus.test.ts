import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { appearance } from '@/composables/useAppearance'
import { cancelScan, data, lastScan, initialize, notice, projectDraft, scan, startScan } from '@/composables/useWorkspace'
import { previewData } from '@/lib/preview'
import type { ScanProgress, Snapshot } from '@/lib/types'
import SettingsDialog from './SettingsDialog.vue'
import WorkspaceDock from './WorkspaceDock.vue'

/** 只替换桌面通信，真实组件通过工作区监听器接收进度，不依赖本机目录或浏览器模拟扫描。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }))

/** 同一工作区在两种侧栏宽度和原生设置弹窗内分别渲染。 */
async function renderViews() {
  /** 侧栏在相同的项目视图下折叠，不改变扫描状态。 */
  const props = { active: '', view: 'all' }
  appearance.collapsed = false
  /** 展开侧栏提供来源、计数和图标按钮。 */
  const dock = await renderToString(h(WorkspaceDock, props))
  appearance.collapsed = true
  /** 窄轨不应重复挂载侧栏进度卡或挤入数值。 */
  const rail = await renderToString(h(WorkspaceDock, props))
  /** 通过设置的正式入口验证取消按钮仍在模态对话框的焦点范围内。 */
  const settings = await renderToString(h(SettingsDialog, { initial: 'sources' }))
  return { dock, rail, settings }
}

/** 将本轮计数送入初始化时绑定的监听器，保留未改变的原生字段。 */
function progress(update: Partial<ScanProgress>) {
  /** 监听器由实际工作区初始化注册，使用与桌面一致的事件结构。 */
  const [[event, receive]] = vi.mocked(listen).mock.calls
  const request = vi.mocked(invoke).mock.calls.filter(([name]) => name === 'start_scan').at(-1)!
  const { operationId } = request[1] as { operationId: string }
  receive({ event, id: 1, payload: { operationId, progress: { ...scan.value, ...update }, scope: '全部来源', cancelling: false } })
}

/** 提示消退后再检查界面，防止把短暂通知误当成可回顾的摘要。 */
async function afterRefresh() {
  await projectDraft('demo-0')
  vi.advanceTimersByTime(5000)
  return renderViews()
}

describe('工作台与项目来源设置的扫描状态', () => {
  /** 每次渲染测试各自注册和释放桌面监听器。 */
  let unlisten: () => void

  beforeEach(async () => {
    vi.useFakeTimers()
    vi.resetAllMocks()
    notice.value = lastScan.value = null
    vi.mocked(listen).mockResolvedValue(vi.fn())
    vi.mocked(invoke).mockResolvedValueOnce(null).mockResolvedValueOnce(previewData()).mockResolvedValueOnce('示例数据目录')
    unlisten = await initialize()
  })

  afterEach(() => {
    unlisten()
    appearance.collapsed = false
    vi.clearAllTimers()
    vi.useRealTimers()
  })

  it('首次进入不虚构扫描结果，侧栏展开与折叠都保留可访问的刷新入口', async () => {
    /** 默认没有任何原生扫描事件。 */
    const { dock, rail, settings } = await renderViews()
    for (const html of [dock, rail]) {
      expect(html).toMatch(/<button[^>]*title="刷新项目来源"[^>]*aria-label="刷新项目来源"/)
      expect(html).not.toMatch(/scan-card|scan-rail|取消扫描/)
    }
    expect(settings).toContain('全部刷新')
    expect(settings).not.toMatch(/最近一次扫描|取消扫描/)
  })

  it('来源深度、目录和上次完成时间分别展示，失败时仍保留上次完成时间', async () => {
    const source = data.value.sources[0]
    source.name = '中文目录'.repeat(12)
    source.path = 'E:/本地工作区/' + '项目来源/'.repeat(12)
    source.depth = 3
    expect((await renderViews()).settings).toContain('暂无完成记录')
    source.lastScan = 1787993988000
    source.error = '来源不可用'
    const { settings } = await renderViews()
    expect(settings).toContain(source.name + ' 扫描深度')
    expect(settings).toContain('title="' + source.path + '"')
    expect(settings).toContain('class="scan-time"')
    expect(settings).toContain(new Date(source.lastScan).toLocaleString('zh-CN'))
    expect(settings).toContain(source.error)
  })

  it('两处都只能取消一次，窄轨只保留图标，清单更新时隐藏取消和旧结果', async () => {
    await startScan()
    progress({ source: '长来源<&>名称'.repeat(12), processed: 123456, added: 12, existing: 345, skipped: 67, failed: 8 })
    /** 检查实际的原生按钮与可读名称，避免仅测试内部取消标志。 */
    const running = await renderViews()
    for (const html of Object.values(running)) {
      expect(html.match(/title="取消扫描"/g)).toHaveLength(1)
      expect(html).toMatch(/<button[^>]*type="button"[^>]*aria-label="取消扫描"[^>]*>/)
      expect(html).not.toMatch(/<button[^>]*aria-label="取消扫描"[^>]*disabled/)
      expect(html).toContain('role="status"')
      expect(html).toContain('正在扫描')
    }
    expect(running.rail).toContain('sr-only')
    expect(running.rail).not.toMatch(/scan-card|scan-meta|123456/)
    for (const html of [running.dock, running.settings]) {
      expect(html).toContain('长来源&lt;&amp;&gt;名称')
      expect(html).toContain('已遍历 123456')
    }
    await cancelScan()
    progress({ processed: 123457 })
    /** 后续进度仍应显示已请求取消并禁用按钮。 */
    const cancelling = await renderViews()
    for (const html of Object.values(cancelling)) {
      expect(html).toContain('正在取消…')
      expect(html).toMatch(/<button[^>]*aria-label="正在取消…"[^>]*disabled/)
      expect(html).not.toContain('title="取消扫描"')
    }
    /** 人为推迟快照，确保状态在两个独立的异步响应之间可见。 */
    let finish!: (value: Snapshot) => void
    vi.mocked(invoke).mockReturnValueOnce(new Promise<Snapshot>(resolve => { finish = resolve }))
    progress({ running: false, cancelled: true })
    for (const html of Object.values(await renderViews())) {
      expect(html).toContain('正在更新项目清单…')
      expect(html).not.toMatch(/title="取消扫描"|title="刷新项目来源"|最近一次扫描/)
    }
    finish(previewData())
    /** 取消后的统计仅在来源设置可查，最后一个来源不应被误作本次扫描范围。 */
    const { dock, rail, settings } = await afterRefresh()
    expect(notice.value).toBeNull()
    expect(dock + rail).not.toMatch(/scan-card|scan-rail|最近一次扫描/)
    expect(settings).toContain('aria-label="最近一次扫描"')
    expect(settings).not.toContain('长来源')
    for (const text of ['已取消', '全部来源', '已遍历 123457', '新增 12', '已有 345', '跳过 67', '失败 8']) {
      expect(settings).toContain(text)
    }
  })

  it('单个来源摘要保留发起时名称，下一轮不混入旧统计，并可展开两类错误', async () => {
    await startScan('demo-source')
    vi.mocked(invoke).mockResolvedValueOnce(previewData())
    progress({ running: false, source: '末次事件', added: 42 })
    /** 正常完成也能在通知消失后回顾，本次范围来自用户选择的来源。 */
    const completed = await afterRefresh()
    expect(completed.settings).toContain('已完成')
    expect(completed.settings).toContain('新增 42')
    expect(completed.settings).toContain('title="本地项目"')
    expect(completed.settings).not.toContain('末次事件')
    await startScan()
    expect((await renderViews()).settings).not.toMatch(/最近一次扫描|新增 42/)
    vi.mocked(invoke).mockRejectedValueOnce('清单读取中断')
    progress({ running: false, failed: 1, error: '目录不可读' })
    await projectDraft('demo-0')
    notice.value = null
    /** 保留原生可键盘展开的详情，不依赖已经关闭的全局提示。 */
    const { settings } = await renderViews()
    expect(settings).toMatch(/<details[^>]*>.*<summary[^>]*>项目清单未更新，查看详情<\/summary>/s)
    expect(settings).toContain('更新项目清单失败：清单读取中断')
    expect(settings).toContain('目录不可读')
  })
})
