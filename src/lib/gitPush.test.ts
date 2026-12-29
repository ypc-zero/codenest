import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { cancelGitPush, previewGitPublish, previewGitPush, publishGitBranch, pushGitCurrent } from './gitPush'

/** 精确记录命令边界，所有场景都禁止启动真实 Git 或连接远端。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 仅三项确认参数来自推送窗口。额外混入的项目、目标和选项都不能进入原生写入。 */
const request = {
  expected: '预览时的工作树', token: '原生推送令牌', operationId: '7161495c-75c7-41f3-8f88-02917d5958d4',
  projectId: '其他项目', remote: '其他远端', destination: 'refs/heads/其他分支', options: ['--force'],
}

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
    await expect(pushGitCurrent('甲', request)).rejects.toThrow('桌面')
    await expect(cancelGitPush('甲', request.operationId)).rejects.toThrow('桌面')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_push_preview', { projectId: '甲', expected: '当前版本' })
  })

  it('确认和取消仅传约定字段，保留跟踪警告与取消回执', async () => {
    /** 即使调用方传入额外字段，原生端只能收到已经核对的两个版本和操作标识。 */
    const { expected, token, operationId } = request
    vi.mocked(invoke).mockResolvedValueOnce('请核对跟踪状态').mockResolvedValueOnce(false)
    await expect(pushGitCurrent('甲', request)).resolves.toBe('请核对跟踪状态')
    await expect(cancelGitPush('甲', operationId)).resolves.toBe(false)
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_push_current', { projectId: '甲', expected, token, operationId }],
      ['git_cancel_push', { projectId: '甲', operationId }],
    ])
  })

  it('首次发布仅增加选定远端，排除额外地址和引用，普通浏览器不能访问命令', async () => {
    /** 显式选择的远端与普通推送的无目标接口分开验证。 */
    const { expected, remote, token, operationId } = request
    /** 警告已包含成功提示，不能在 IPC 封装中改写成失败或重复包装。 */
    const warning = '发布已成功，但未能设置上游。'
    await previewGitPublish('甲', expected, remote)
    vi.mocked(invoke).mockResolvedValueOnce(warning)
    /** 多余的 URL、目标引用与命令选项不会透传给桌面端。 */
    const extra = { ...request, url: '未授权的地址' }
    await expect(publishGitBranch('甲', extra)).resolves.toBe(warning)
    vi.mocked(isTauri).mockReturnValue(false)
    await expect(previewGitPublish('甲', expected, remote)).rejects.toThrow('桌面')
    await expect(publishGitBranch('甲', request)).rejects.toThrow('桌面')
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_publish_preview', { projectId: '甲', expected, remote }],
      ['git_publish_branch', { projectId: '甲', expected, remote, token, operationId }],
    ])
  })

  it('发布演示按手选远端展示完整本地历史、空树补丁与父提交，始终只读', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=publish' } })
    vi.resetModules()
    /** 只在显式浏览器演示参数生效后加载模块，保证取到同一份隔离样例。 */
    const [push, remote, compare, history] = await Promise.all([
      import('./gitPush'), import('./gitRemote'), import('./gitAdvance'), import('./gitHistory'),
    ])
    expect(await remote.loadGitTracking('甲')).toMatchObject({ state: 'none', headState: 'branch', remotes: ['origin', 'backup'] })
    await remote.previewGitFetch('甲', 'origin', '')
    await expect(push.previewGitPublish('甲', '', '其他')).rejects.toThrow('不可用')
    /** 发布预览只展示选定的 backup，排除项为占位符且没有写令牌。 */
    const view = await push.previewGitPublish('甲', '', 'backup')
    expect(view.reverse).toBeUndefined()
    expect(view).toMatchObject({ remote: 'backup', destination: 'refs/heads/main', upstream: 'backup/main', token: null,
      ahead: 3, behind: 0, comparison: { initial: true, head: '0'.repeat(40), base: '4b825dc642cb6eb9a060e54bf8d69288fbee4904' } })
    expect(view.endpoint).toContain('backup.example')
    expect(view.comparison.target).toMatch(/^[0-9a-f]{40}$/)
    /** 分页可追溯到根提交，最终文件只包含已提交的样式表。 */
    const first = await compare.loadIncomingPage('甲', view.comparison, 0, 2)
    /** 最后一页包含初始化提交，普通推送演示会将其排除。 */
    const last = await compare.loadIncomingPage('甲', view.comparison, 2, 2)
    expect(first.hasMore).toBe(true)
    expect(first.commits[0].oid).toBe(view.comparison.target)
    expect(last.hasMore).toBe(false)
    expect(last.commits[0].parents).toEqual([])
    /** 空树比较必须使用新增补丁，不能混入改动列表中的同路径未提交内容。 */
    const files = await compare.loadIncomingFiles('甲', view.comparison)
    expect(files).toEqual([{ path: 'src/theme.css', status: 'A', originalPath: null }])
    /** 整批文件及合并节点相对两个父提交的补丁必须指向同一最终版本。 */
    const changes = await compare.loadIncomingDiff('甲', view.comparison, files[0])
    expect(changes.content).toContain('@@ -0,0')
    expect(changes.content).toContain('+  --row-height: 40px')
    for (const parent of first.commits[0].parents) {
      /** 首次发布既能检查合并节点，也能沿用原历史详情切换比较父提交。 */
      const diff = await history.loadCommitDiff('甲', view.comparison.target, parent, files[0])
      expect(diff.content).toContain('+  --row-height: 40px')
    }
    /** 第一次提交的主题与最终版本不同，查看详情不会改变最终文件。 */
    const root = await history.loadCommitDetail('甲', last.commits[0].oid, null)
    expect(root.files[0].status).toBe('A')
    expect((await history.loadCommitDiff('甲', root.oid, root.parent, root.files[0])).content).toContain('48px')
    vi.mocked(isTauri).mockReturnValue(true)
    await expect(push.publishGitBranch('甲', request)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })

  it.each(['?previewGit=1', '?previewGit=1&setup=localUpstream'])('分叉演示 %s 固定完整端点，两个方向的同名文件从同一行高开始比较', async search => {
    vi.mocked(isTauri).mockReturnValue(false)
    vi.stubGlobal('window', { location: { search } })
    vi.resetModules()
    /** 通过页面真实使用的接口读取演示，不直接调用样例生成函数。 */
    const [compare, push, remote, history] = await Promise.all([
      import('./gitAdvance'), import('./gitPush'), import('./gitRemote'), import('./gitHistory'),
    ])
    /** 预览上游即可拿到本地只读比较，不能依赖推送预检或连接远端。 */
    const view = await compare.previewGitAdvance('甲', '')
    expect(view.token).toBeNull()
    /** 反向版本必须排除本机所记录的上游，基点保持不变。 */
    const local = view.reverse!
    /** 默认范围必须排除本地 HEAD，并显示三条上游独有提交。 */
    const upstream = view.comparison
    expect(local).toMatchObject({ head: upstream.target, target: upstream.head, base: upstream.base })
    expect(local.version).not.toBe(upstream.version)
    for (const oid of [local.target, upstream.target, local.base]) expect(oid).toMatch(/^[0-9a-f]{40}$/)
    if (search.includes('localUpstream')) {
      expect(await remote.loadGitTracking('甲')).toMatchObject({ remotes: [], upstreamRemote: '.', state: 'tracking' })
      await expect(push.previewGitPush('甲', '')).rejects.toThrow('本地分支')
    } else expect(await push.previewGitPush('甲', '')).toMatchObject({ comparison: local, reverse: upstream, token: null })

    for (const [range, count, height] of [[local, 2, 40], [upstream, 3, 36]] as const) {
      /** 每一侧排除共同祖先，历史第一条与该侧端点完全相同。 */
      const page = await compare.loadIncomingPage('甲', range, 0, 60)
      expect(page.commits).toHaveLength(count)
      expect(page.commits[0].oid).toBe(range.target)
      expect(page.commits[count - 1].parents).toEqual([range.base])
      /** 同一个文件的整体比较和首条提交在第一父节点下都应展示该侧最终结果。 */
      const files = await compare.loadIncomingFiles('甲', range)
      expect(files[0].path).toBe('src/theme.css')
      /** 整体文件以固定基点的 48px 为旧值。 */
      const patch = await compare.loadIncomingDiff('甲', range, files[0])
      expect(patch.content).toContain('-  --row-height: 48px')
      expect(patch.content).toContain('+  --row-height: ' + height + 'px')
      expect(await history.loadCommitDiff('甲', range.target, page.commits[0].parents[0], files[0])).toEqual(patch)
    }
    expect(invoke).not.toHaveBeenCalled()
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
    if (!ahead || !behind) {
      expect(advance.reverse).toBeUndefined()
      expect(view.reverse).toBeUndefined()
    }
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
    // 即使演示页面后来获得桌面标识，也不能绕过预览模式的只读限制。
    vi.mocked(isTauri).mockReturnValue(true)
    await expect(push.pushGitCurrent('甲', request)).rejects.toThrow('桌面')
    await expect(push.cancelGitPush('甲', request.operationId)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })
})
