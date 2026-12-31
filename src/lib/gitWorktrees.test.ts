import { beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { hasOpenWorktree, loadWorktrees, previewRemoval, previewWorktree, removalBlock, selectedTree,
  treeLabel, writeWorktree, type WorktreeEntry, type WorktreeRequest } from './gitWorktrees'

/** 保留前端实际参数组装与版本检查，只替换 Tauri 边界。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: () => true }))
vi.mock('./git', () => ({ previewGit: false }))
/** 模拟带空格的 Windows 检出。选择版本与写入预检版本故意不同。 */
const entry: WorktreeEntry = {
  path: 'D:/项目/工作树 A', oid: 'a'.repeat(40), branch: 'release/中文', token: 'row',
  current: false, main: false, locked: false, reason: null, available: true, bare: false, prunable: false,
}
const selection = selectedTree(entry)
beforeEach(() => { vi.mocked(invoke).mockReset() })

describe('工作树确认', () => {
  it('主树、当前、锁定、失效登记和打开的子项目都不可移除，名称前缀相同的相邻目录不受影响', () => {
    for (const flags of [{ main: true }, { current: true }, { locked: true }, { available: false }, { prunable: true }, { bare: true }])
      expect(removalBlock({ ...entry, ...flags }, [])).toBeTruthy()
    expect(removalBlock(entry, ['d:\\项目\\工作树 a\\子目录'])).toContain('关闭')
    expect(removalBlock(entry, [entry.path + 'B'])).toBe('')
    expect(hasOpenWorktree(entry.path, [entry.path + '/'])).toBe(true)
  })

  it('允许显示分离 HEAD 和无提交登记，错误对象不能伪装成空列表', async () => {
    expect(treeLabel({ ...entry, branch: null })).toContain('分离')
    expect(treeLabel({ ...entry, oid: null })).toBe(entry.branch)
    vi.mocked(invoke).mockResolvedValueOnce([entry]).mockResolvedValueOnce([{ ...entry, oid: '0'.repeat(40) }])
    await expect(loadWorktrees('p', 'source')).resolves.toEqual([entry])
    await expect(loadWorktrees('p', 'source')).rejects.toThrow()
  })

  it('创建预检不能替换分支或切换新建意图，写入保留原目录和预检令牌', async () => {
    const input = { path: entry.path, branch: 'new', newBranch: true }
    vi.mocked(invoke).mockResolvedValueOnce({ ...input, newBranch: false, token: 'plan', oid: entry.oid })
    await expect(previewWorktree('p', 'source', input)).rejects.toThrow()
    await writeWorktree('p', { action: 'add', expected: 'source', token: 'plan', input })
    expect(invoke).toHaveBeenLastCalledWith('git_worktree_add', { projectId: 'p', expected: 'source', token: 'plan', ...input })
  })

  it('解锁明确发送目标状态，不能沿用输入的原因或发送整行', async () => {
    await writeWorktree('p', { action: 'unlock', selection: entry, expected: 'source', reason: '旧原因' })
    expect(invoke).toHaveBeenCalledWith('git_worktree_lock',
      { projectId: 'p', expected: 'source', selection, locked: false, reason: '' })
  })

  it('选中行与预检的提交和分支都要一致，执行带上三个独立版本', async () => {
    vi.mocked(invoke).mockResolvedValueOnce({ ...entry, oid: 'b'.repeat(40) }).mockResolvedValueOnce({ ...entry, branch: null })
    for (let i = 0; i < 2; i++) await expect(previewRemoval('p', 'source', entry)).rejects.toThrow()
    await writeWorktree('p', { action: 'remove', selection, expected: 'source', token: 'plan' })
    expect(invoke).toHaveBeenLastCalledWith('git_worktree_remove', { projectId: 'p', expected: 'source', selection, token: 'plan' })
  })

  it('缺少有效令牌或未知操作都不能触发删除', async () => {
    for (const request of [{ action: 'remove', token: '' }, { action: 'unknown', token: 'plan' }]) {
      await expect(writeWorktree('p', { ...request, selection, expected: 'source' } as WorktreeRequest)).rejects.toThrow()
    }
    expect(invoke).not.toHaveBeenCalled()
  })
})
