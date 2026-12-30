import { afterEach, describe, expect, it, vi } from 'vitest'
import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke } from '@tauri-apps/api/core'
import { previewAdvance } from '@/lib/gitPreview'
import type { MergePanel } from '@/composables/useGitAdvance'
import GitMergePreview from './GitMergePreview.vue'

/** 与开发浏览器一样，禁止接触真实工作树。未明确启用演示时，读操作也不能调用 IPC。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => false, invoke: vi.fn() }))

/** 使用已有分叉图核对实际模板，方向固定为本机上游进入本地分支。 */
const view = previewAdvance()

/** 用实际组件渲染中文反馈，防止模板把空冲突清单或截断误报为没有改动。 */
function render(panel: MergePanel) {
  return renderToString(h(GitMergePreview, { view, panel }))
}

describe('分叉合并预检的浏览器演示与结果说明', () => {
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.resetModules()
    expect(invoke).not.toHaveBeenCalled()
  })

  it.each([
    ['clean', '预计无冲突', '相对 HEAD 的预计净变动', 'docs/工作台指南.md', '冲突路径'],
    ['truncated', '预计无冲突', '路径清单已截断', '已显示 2 条', '共 2 条'],
    ['conflict', '预计有冲突', '冲突路径', 'src/theme.css', '预计净变动'],
    ['empty', '预计有冲突', '未列出具体冲突路径', '仍判定为冲突', '预计无冲突'],
    ['blocked', '预检受阻', '无法判断是否有冲突', '工作树中有未提交的改动', '<ul'],
  ])('merge=%s 用独立结果解释路径，不混入单侧比较', async (mode, verdict, label, content, excluded) => {
    vi.stubGlobal('window', { location: { search: '?previewGit=1&merge=' + mode } })
    vi.resetModules()
    /** 与真实浏览器一样在确定 URL 后初始化演示开关。 */
    const { previewGitMerge } = await import('@/lib/gitMerge')
    const result = await previewGitMerge('演示', '', view)
    const html = await render({ status: 'ready', result })
    for (const text of [view.root, view.branch, view.upstream, '并入当前分支', '不写入仓库', verdict, label, content]) {
      expect(html).toContain(text)
    }
    expect(html).not.toContain(excluded)
    expect(html).not.toContain('<button')
  })

  it('等待时说明取消边界，错误只提示失败，不显示旧路径', async () => {
    expect(await render({ status: 'loading' })).toContain('后台会自动回收临时对象')
    vi.stubGlobal('window', { location: { search: '?previewGit=1&merge=error' } })
    vi.resetModules()
    const { previewGitMerge } = await import('@/lib/gitMerge')
    await expect(previewGitMerge('演示', '', view)).rejects.toThrow('读取临时合并结果失败')
    const html = await render({ status: 'error', message: '读取临时合并结果失败' })
    expect(html).toContain('role="alert"')
    expect(html).toContain('读取临时合并结果失败')
    expect(html).not.toMatch(/<ul|预计无冲突|预计有冲突/)
  })

  it.each(['?previewGit=1&merge=clean', '?merge=clean'])('浏览器 %s 无法用伪造令牌调用合并写入', async search => {
    vi.stubGlobal('window', { location: { search } })
    vi.resetModules()
    const { applyGitMerge } = await import('@/lib/gitMerge')
    await expect(applyGitMerge('演示', { expected: '版本', comparison: view.comparison, token: '伪造' })).rejects.toThrow('桌面应用')
  })

  it('无冲突但只读时保留原生原因', async () => {
    /** 原因由桌面端说明，不能被“预计无冲突”覆盖。 */
    const { root, branch, upstream, comparison: { head, target, base } } = view
    const html = await render({ status: 'ready', result: {
      root, branch, upstream, head, target, base, paths: [], outcome: 'clean', truncated: false, confirmation: null,
      reason: '尚未配置提交身份',
    } })
    expect(html).toContain('预计无冲突')
    expect(html).toContain('尚未配置提交身份')
  })

  it('仅提供 merge 参数不能开启浏览器模拟', async () => {
    vi.stubGlobal('window', { location: { search: '?merge=clean' } })
    vi.resetModules()
    const { previewGitMerge } = await import('@/lib/gitMerge')
    await expect(previewGitMerge('演示', '版本', view)).rejects.toThrow('桌面应用')
  })
})
