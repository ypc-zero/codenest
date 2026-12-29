import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { linkGitUpstream, loadGitUpstreamChoices, previewGitUpstream, type LinkRequest } from './gitLinkUpstream'

/** 只记录桌面边界，不读取磁盘、启动 Git 或访问远端。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 使用带层级的远端和中文短名，确保参数没有按首个或最后一个斜杠错误拆分。 */
const request: LinkRequest = {
  expected: '工作树版本', remote: '团队/镜像', remoteBranch: 'feature/测试', token: '关联版本',
}

describe('已有上游的离线命令边界', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => {
    vi.unstubAllGlobals()
    vi.resetModules()
  })

  it('候选、预览和写入只传约定字段，原样返回成功提示或空值', async () => {
    /** 预览不接受调用方指定的工作树、提交编号或写入令牌。 */
    const { expected, remote, remoteBranch } = request
    /** 即使调用方附带额外字段也不能覆盖项目或扩大原生命令范围。 */
    const extra = { ...request, projectId: '乙', root: '别处', url: '未授权', options: ['--force'], target: '伪造' }
    /** 原生端成功后需要核对状态时返回的原始说明。 */
    const warning = '关联已完成，请刷新后核对。'
    vi.mocked(invoke).mockResolvedValueOnce([remoteBranch]).mockResolvedValueOnce({ token: request.token })
      .mockResolvedValueOnce(warning).mockResolvedValueOnce(null)
    await expect(loadGitUpstreamChoices('甲', expected, remote)).resolves.toEqual([remoteBranch])
    await expect(previewGitUpstream('甲', expected, remote, remoteBranch)).resolves.toEqual({ token: request.token })
    await expect(linkGitUpstream('甲', extra)).resolves.toBe(warning)
    await expect(linkGitUpstream('甲', request)).resolves.toBeNull()
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_upstream_choices', { projectId: '甲', expected, remote }],
      ['git_upstream_preview', { projectId: '甲', expected, remote, remoteBranch }],
      ['git_link_upstream', { projectId: '甲', ...request }],
      ['git_link_upstream', { projectId: '甲', ...request }],
    ])
  })

  it('拒绝空版本、缺失令牌、本地占位符、地址和选项，不发送桌面命令', async () => {
    for (const remote of ['', '.', '-v', 'refs/remotes/甲', '../甲', 'https://example.invalid', 'a b', 'a//b', 'ori\u200bgin']) {
      await expect(loadGitUpstreamChoices('甲', request.expected, remote)).rejects.toThrow('远端')
    }
    for (const field of ['expected', 'remoteBranch', 'token']) {
      await expect(linkGitUpstream('甲', { ...request, [field]: ' ' })).rejects.toThrow()
    }
    for (const remoteBranch of ['', 'HEAD', '--all', 'refs/remotes/团队/分支', 'feature/../测试', 'main\n参数', 'main\u202eabc']) {
      await expect(previewGitUpstream('甲', request.expected, request.remote, remoteBranch)).rejects.toThrow('分支')
      await expect(linkGitUpstream('甲', { ...request, remoteBranch })).rejects.toThrow('分支')
    }
    expect(invoke).not.toHaveBeenCalled()
  })

  it.each(['', '?setup=publish', '?previewGit=1', '?previewGit=1&setup=noUpstream'])('浏览器 %s 不开放读写', async search => {
    vi.mocked(isTauri).mockReturnValue(false)
    vi.stubGlobal('window', { location: { search } })
    vi.resetModules()
    /** 重新求值开发开关，防止静态导入缓存替代被测浏览器环境。 */
    const api = await import('./gitLinkUpstream')
    await expect(api.loadGitUpstreamChoices('甲', '', 'origin')).rejects.toThrow('桌面')
    await expect(api.previewGitUpstream('甲', '', 'origin', 'main')).rejects.toThrow('桌面')
    await expect(api.linkGitUpstream('甲', request)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })

  it('发布演示仅展示本机样例，不能跨远端选分支或在容器标记变化后写入', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=publish' } })
    vi.resetModules()
    /** 对照工作台的演示工作树和历史编号，核对跟踪分支没有虚构写入授权。 */
    const [api, sample] = await Promise.all([import('./gitLinkUpstream'), import('./gitPreview')])
    await expect(api.loadGitUpstreamChoices('甲', '', 'origin')).resolves.toContain('feature/测试')
    await expect(api.loadGitUpstreamChoices('甲', '', '其他')).rejects.toThrow('远端')
    await expect(api.previewGitUpstream('甲', '', 'backup', 'feature/测试')).rejects.toThrow('分支')
    for (const remote of sample.previewTracking().remotes) {
      for (const branch of await api.loadGitUpstreamChoices('甲', '', remote)) {
        /** 每一个可选项都有完整端点、准确的显示名称和空写入令牌。 */
        const view = await api.previewGitUpstream('甲', '', remote, branch)
        expect(view).toMatchObject({ root: sample.repository.root, branch: sample.repository.branch, remote,
          remoteBranch: branch, upstream: remote + '/' + branch, token: '', head: sample.commits[0].oid, behind: 0 })
        expect(view.target).toMatch(/^[a-f0-9]{40}$/)
        expect(view.head === view.target).toBe(view.ahead === 0)
      }
    }
    vi.mocked(isTauri).mockReturnValue(true)
    await expect(api.linkGitUpstream('甲', request)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })
})
