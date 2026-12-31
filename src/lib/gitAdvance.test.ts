import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { fastForwardGit, loadIncomingDiff, loadIncomingFiles, loadIncomingPage, previewGitAdvance, previewGitBranch } from './gitAdvance'

/** 所有测试均使用模拟的桌面接口，避免启动真正的 Git。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 只读比较版本不可当作写令牌，文件预览保留重命名前的字面路径。 */
const comparison = { head: '当前', target: '上游', base: '基点', version: '只读版本' }
const file = { path: '新 名', originalPath: '旧 名', status: 'R' }
/** 混入额外字段，验证写入口仅透传由原生端生成的两个版本。 */
const request = { expected: '索引', token: '快进版本', target: '上游', projectId: '伪造', ref: '其他分支', options: ['--squash'] }

describe('上游比较和快进的命令边界', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => { vi.unstubAllGlobals() })

  it('指定分支只传完整引用与固定提交，确认快进另带写令牌', async () => {
    /** 故意混入其他参数，确保不会把命令选项或项目覆盖值传入原生端。 */
    const selection = { reference: 'refs/remotes/origin/topic', oid: 'a'.repeat(64) }
    await previewGitBranch('甲', request.expected, selection.reference, selection.oid)
    await fastForwardGit('甲', { ...request, reference: selection.reference, target: selection.oid })
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_branch_compare', { projectId: '甲', expected: request.expected, ...selection }],
      ['git_branch_forward', { projectId: '甲', expected: request.expected, token: request.token, ...selection }],
    ])
  })

  it('读取单独发命令，确认不能透传任何 Git 目标和额外选项', async () => {
    await previewGitAdvance('甲', '索引')
    await loadIncomingPage('甲', comparison, 60, 60)
    await loadIncomingFiles('甲', comparison)
    await loadIncomingDiff('甲', comparison, file)
    await fastForwardGit('甲', request)
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_advance_preview', { projectId: '甲', expected: '索引' }],
      ['git_incoming_page', { projectId: '甲', comparison, offset: 60, limit: 60 }],
      ['git_incoming_files', { projectId: '甲', comparison }],
      ['git_incoming_diff', { projectId: '甲', comparison, path: file.path, originalPath: file.originalPath }],
      ['git_fast_forward', { projectId: '甲', expected: '索引', token: '快进版本' }],
    ])
  })

  it('拒绝普通浏览器写入与读取，演示可以查看分叉和落后但拿不到写入版本', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    await expect(previewGitAdvance('甲', '')).rejects.toThrow('桌面')
    await expect(loadIncomingPage('甲', comparison, 0, 1)).rejects.toThrow('桌面')
    await expect(loadIncomingFiles('甲', comparison)).rejects.toThrow('桌面')
    await expect(loadIncomingDiff('甲', comparison, file)).rejects.toThrow('桌面')
    await expect(fastForwardGit('甲', request)).rejects.toThrow('桌面')
    for (const setup of ['normal', 'advance']) {
      vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=' + setup } })
      vi.resetModules()
      const api = await import('./gitAdvance')
      const view = await api.previewGitAdvance('甲', '')
      expect(view.token).toBeNull()
      expect(view.ahead).toBe(setup === 'advance' ? 0 : 2)
      const first = await api.loadIncomingPage('甲', view.comparison, 0, 2)
      expect(first.hasMore).toBe(true)
      const files = await api.loadIncomingFiles('甲', view.comparison)
      expect((await api.loadIncomingDiff('甲', view.comparison, files[1])).content).toContain('rename from')
      await expect(api.fastForwardGit('甲', request)).rejects.toThrow('桌面')
    }
    expect(invoke).not.toHaveBeenCalled()
    vi.resetModules()
  })
})
