import { beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { loadGitLocalBranches, switchGitBranch, type BranchRequest } from './gitBranches'

// 所有桌面调用均停在模拟边界，测试不打开仓库或读取个人项目。
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 用完整标识验证 IPC 不会误传界面展示的短标识。 */
const oid = '1234567890abcdef'.repeat(4)
/** 切换现有分支的确认结果，包含打开列表时的原始快照。 */
const request: BranchRequest = { expected: '快照 A', name: 'feature/中文', create: false, targetOid: oid }

describe('本地分支桌面接口', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })

  it('按项目和快照查询，保留分支占用路径及仓库级原因', async () => {
    const result = {
      branches: [{ name: 'main', oid, worktreePath: '测试工作树' }],
      blockedReason: '合并尚未完成。',
    }
    vi.mocked(invoke).mockResolvedValueOnce(result)
    expect(await loadGitLocalBranches('项目 A', request.expected)).toEqual(result)
    expect(invoke).toHaveBeenCalledWith('git_local_branches', { projectId: '项目 A', expected: '快照 A' })
  })

  it('切换只发送约定字段和完整目标标识，新建使用显式空目标，提示原样返回', async () => {
    const warning = '已切换，请检查工作树。'
    vi.mocked(invoke).mockResolvedValueOnce(null).mockResolvedValueOnce(warning)
    const selected = { ...request, projectId: '不能覆盖当前项目', force: true }
    const create = { ...request, name: '新分支', create: true, targetOid: null }
    expect(await switchGitBranch('A', selected)).toBeNull()
    expect(await switchGitBranch('A', create)).toBe(warning)
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_switch_branch', { projectId: 'A', ...request }],
      ['git_switch_branch', { projectId: 'A', ...create }],
    ])
  })

  it('新建不能另选提交，切换不能漏掉目标，桌面拒绝后不重试', async () => {
    await expect(switchGitBranch('A', { ...request, create: true })).rejects.toThrow('目标')
    await expect(switchGitBranch('A', { ...request, targetOid: null })).rejects.toThrow('目标')
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockRejectedValueOnce('目标分支已发生变化。')
    await expect(switchGitBranch('A', request)).rejects.toBe('目标分支已发生变化。')
    expect(invoke).toHaveBeenCalledTimes(1)
  })

  it('普通浏览器无桌面能力时不发送任何命令', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    await expect(loadGitLocalBranches('A', '')).rejects.toThrow('桌面')
    await expect(switchGitBranch('A', request)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })

  it('显式开发预览同时展示当前、可选和占用分支，写入始终被阻止', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    // 预览开关由模块初始化时的 URL 决定，独立加载后恢复全局环境。
    vi.stubGlobal('window', { location: { search: '?previewGit=1' } })
    vi.resetModules()
    try {
      const preview = await import('./gitBranches')
      const { branches } = await preview.loadGitLocalBranches('演示', '')
      expect(branches.map(branch => branch.worktreePath)).toEqual(['演示工作树', null, '演示工作树/工具栏修复'])
      expect(branches.every(branch => branch.oid.length === 40)).toBe(true)
      await expect(preview.switchGitBranch('演示', request)).rejects.toThrow('预览')
      expect(invoke).not.toHaveBeenCalled()
    } finally {
      vi.unstubAllGlobals()
      vi.resetModules()
    }
  })
})
