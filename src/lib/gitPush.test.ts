import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGitPush } from './gitPush'

/** 精确记录命令边界，所有场景都禁止启动真实 Git 或连接远端。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

describe('推送预览与只读演示', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.resetModules()
  })

  it('只用项目和工作树版本预检，普通浏览器不能发送请求', async () => {
    await previewGitPush('甲', '当前版本')
    vi.mocked(isTauri).mockReturnValue(false)
    await expect(previewGitPush('甲', '当前版本')).rejects.toThrow('桌面')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_push_preview', { projectId: '甲', expected: '当前版本' })
  })

  it.each([
    ['push', 2, 0], ['normal', 2, 3], ['advance', 0, 3], ['sync', 0, 0],
  ] as const)('演示 %s 的两个比较方向使用同一份本地历史，均无写入版本', async (setup, ahead, behind) => {
    vi.mocked(isTauri).mockReturnValue(false)
    vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=' + setup } })
    vi.resetModules()
    /** 重载后各模块从同一个显式开发参数读取样例，防止被上一个场景的缓存污染。 */
    const push = await import('./gitPush')
    /** 推送沿用快进的分页、文件及差异查询，测试必须同时核对两种方向。 */
    const compare = await import('./gitAdvance')
    /** 历史页也使用同一份提交数据，可核对此次推送中合并节点的两个父提交。 */
    const history = await import('./gitHistory')
    /** 获取目标即便改选为 backup，推送预检也只看当前分支的 origin 上游。 */
    const remote = await import('./gitRemote')
    await remote.previewGitFetch('甲', 'backup', '')
    /** 推送起点是本机保存的上游，终点是工作树的当前提交。 */
    const view = await push.previewGitPush('甲', '')
    /** 以同一份数据反向查看上游，核对两个方向共用一个比较起点。 */
    const advance = await compare.previewGitAdvance('甲', '')
    expect(view).toMatchObject({ ahead, behind, token: null, remote: 'origin', destination: 'refs/heads/main',
      comparison: { head: advance.comparison.target, target: advance.comparison.head, base: advance.comparison.base } })
    expect(advance.token).toBeNull()
    expect(view.endpoint).toContain('git.example')
    /** 每次仅取一个提交，以两条本地历史覆盖继续翻页的行为。 */
    const first = await compare.loadIncomingPage('甲', view.comparison, 0, 1)
    /** 净变化只能包含本地历史实际修改的文件。 */
    const files = await compare.loadIncomingFiles('甲', view.comparison)
    expect(first.hasMore).toBe(ahead > 1)
    if (ahead) {
      /** 本地最新提交是合并节点，不能取到上游演示中的普通提交。 */
      const merge = first.commits[0]
      expect(merge.oid).toBe(view.comparison.target)
      expect(merge.parents).toHaveLength(2)
      /** 第二页到达最后一条本地独有提交，排除共同祖先。 */
      const second = await compare.loadIncomingPage('甲', view.comparison, 1, 1)
      expect(second.commits[0].oid).toBe(merge.parents[1])
      expect(second.hasMore).toBe(false)
      expect(files.map(file => file.path)).toEqual(['src/theme.css'])
      /** 整体补丁从共同祖先到本地 HEAD。 */
      const net = await compare.loadIncomingDiff('甲', view.comparison, files[0])
      /** 改选第二个父节点后，同一文件应显示不同的补丁。 */
      const detail = await history.loadCommitDetail('甲', merge.oid, merge.parents[1])
      expect(detail.parent).toBe(merge.parents[1])
      expect(await history.loadCommitDiff('甲', merge.oid, detail.parent, detail.files[0])).not.toEqual(net)
    } else {
      expect(first.commits).toEqual([])
      expect(files).toEqual([])
    }
    expect(invoke).not.toHaveBeenCalled()
  })
})
