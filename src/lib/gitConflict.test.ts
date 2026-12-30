import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import type { GitChange, GitConflictDetail } from './git'

/** 只捕获命令和参数，测试不接触桌面进程、真实仓库或远端。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 显式切换环境后再导入，确保开发演示开关与实际页面初始化一致。 */
async function environment(search: string, desktop = false) {
  vi.mocked(isTauri).mockReturnValue(desktop)
  vi.stubGlobal('window', { location: { search } })
  vi.resetModules()
  return import('./git')
}

describe('冲突详情桌面边界与只读预览', () => {
  /** 路径特意包含空格和非 ASCII 字符，核验原文透传。 */
  const change: GitChange = { path: '文档/工作 台.md', status: 'U', layer: 'unstaged', originalPath: null }
  beforeEach(() => { vi.resetAllMocks() })
  afterEach(() => { vi.unstubAllGlobals(); vi.resetModules() })

  it('桌面调用只携带项目、相对路径、列表版本，浏览器参数不能替换真实数据', async () => {
    /** 桌面端即便带有同名参数，也走真实的只读查询接口。 */
    const git = await environment('?previewGit=1&setup=conflict', true)
    /** 删除与修改只剩两个槽位，不能补出第 2 阶段。 */
    const detail: GitConflictDetail = {
      path: change.path, code: 'DU', renames: [], renameNote: null,
      stages: [
        { stage: 1, mode: '100644', oid: 'a'.repeat(40), preview: { kind: 'text', content: '旧' } },
        { stage: 3, mode: '100755', oid: 'b'.repeat(40), preview: { kind: 'text', content: '' } },
      ],
      working: { kind: 'notice', content: '无法显示组合差异。' },
    }
    vi.mocked(invoke).mockResolvedValueOnce(detail)
    await expect(git.loadGitConflictDetail('项目', change.path, '列表版本')).resolves.toEqual(detail)
    await expect(git.loadGitConflictDetail('项目', change.path, '')).rejects.toThrow('刷新')
    await expect(git.setGitStaged('项目', change, '列表版本')).rejects.toThrow('冲突')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_conflict_detail', {
      projectId: '项目', path: change.path, expected: '列表版本',
    })
  })

  it.each(['', '?setup=conflict', '?previewGit=1', '?previewGit=1&setup=publish'])('浏览器 %s 不混用冲突样例，也不转发写入', async search => {
    /** 未指定冲突的页面只允许各自原有的预览场景。 */
    const git = await environment(search)
    if (git.previewGit) expect((await git.loadGitRepository('样例')).changes.some(item => item.status === 'U')).toBe(false)
    else await expect(git.loadGitRepository('样例')).rejects.toThrow('桌面')
    await expect(git.loadGitConflictDetail('样例', change.path, '模拟版本')).rejects.toThrow('桌面')
    await expect(git.openGitFile('样例', '模拟目录', change.path, false)).rejects.toThrow('桌面')
    await expect(git.setGitStaged('样例', { ...change, status: 'M' }, '模拟版本')).rejects.toThrow('桌面')
    await expect(git.commitGitStaged('样例', '模拟版本', '说明', '身份')).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })

  it('仅冲突演示注入未解决路径，能读取全部演示详情和普通补丁，没有任何原生调用', async () => {
    /** 演示仓库既有冲突也有普通文件，方便直接切换验证。 */
    const git = await environment('?previewGit=1&setup=conflict')
    /** 公共样例必须保持原状，不能影响其他菜单的预览。 */
    const repo = await git.loadGitRepository('样例')
    /** 只使用列表中实际给出的冲突路径。 */
    const conflicts = repo.changes.filter(item => item.status === 'U')
    expect(conflicts.length).toBeGreaterThan(1)
    expect(repo.writeToken).toBe('')
    expect((await import('./gitPreview')).previewRepository().changes.some(item => item.status === 'U')).toBe(false)
    for (const item of conflicts) {
      expect(item.layer).toBe('unstaged')
      /** 演示中同一路径可重复复核，其他冲突保留具体的限制说明。 */
      const detail = await git.loadGitConflictDetail('样例', item.path, '')
      expect(detail.path).toBe(item.path)
      if (item.path === 'src/layout.css') {
        expect(detail.draft?.blocks.map(block => block.base)).toEqual(['  gap: 8px;\n', '  padding: 4px;\n'])
        expect(detail.draft?.token).toBeTruthy()
        expect((await git.loadGitConflictDetail('样例', item.path, '')).draft).toEqual(detail.draft)
      } else expect(detail.draftNote).toBeTruthy()
    }
    expect(conflicts.some(item => item.path === 'src/layout.css')).toBe(true)
    /** 即使直接调用封装，演示也不能打开磁盘文件、调整暂存或提交。 */
    const ordinary = repo.changes.find(item => item.status === 'M')!
    expect((await git.loadGitDiff('样例', ordinary, '')).kind).toBe('patch')
    await expect(git.loadGitConflictDetail('样例', ordinary.path, '')).rejects.toThrow('演示')
    await expect(git.openGitFile('样例', repo.root, conflicts[0].path, true)).rejects.toThrow('桌面')
    await expect(git.setGitStaged('样例', ordinary, '版本')).rejects.toThrow('桌面')
    await expect(git.commitGitStaged('样例', '版本', '说明', '身份')).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })
})
