import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { cancelGitFetch, fetchGitRemote, loadGitTracking, previewGitFetch } from './gitRemote'

/** 模拟桌面入口，保证单测不创建 Git 进程。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 预检时用户看到的远端与仓库版本，其他字段不会成为进程参数。 */
const request = { remote: 'mirror', expected: '仓库', token: '配置', operationId: '本次任务' }

describe('离线跟踪、显式获取和取消的命令边界', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => { vi.unstubAllGlobals() })

  it('读取与预检只执行本机命令，获取和取消分别传递允许的参数', async () => {
    await loadGitTracking('甲')
    await previewGitFetch('甲', request.remote, request.expected)
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_tracking', { projectId: '甲' }],
      ['git_fetch_preview', { projectId: '甲', remote: 'mirror', expected: '仓库' }],
    ])
    const extra = { ...request, projectId: '乙', url: '私有地址', options: ['--prune'], refspec: '任意范围' }
    await fetchGitRemote('甲', extra)
    vi.mocked(invoke).mockResolvedValueOnce(true)
    expect(await cancelGitFetch('甲', request.operationId)).toBe(true)
    expect(vi.mocked(invoke).mock.calls.slice(2)).toEqual([
      ['git_fetch_remote', { projectId: '甲', ...request }],
      ['git_cancel_fetch', { projectId: '甲', operationId: request.operationId }],
    ])
  })

  it('拒绝或失败不会自动重发获取', async () => {
    vi.mocked(invoke).mockRejectedValueOnce('远端配置已变化')
    await expect(fetchGitRemote('甲', request)).rejects.toBe('远端配置已变化')
    expect(invoke).toHaveBeenCalledTimes(1)
  })

  it('普通浏览器和开发预览均不能发出获取或取消命令', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    await expect(loadGitTracking('甲')).rejects.toThrow('桌面')
    await expect(previewGitFetch('甲', 'origin', '旧')).rejects.toThrow('桌面')
    await expect(fetchGitRemote('甲', request)).rejects.toThrow('桌面')
    for (const setup of ['normal', 'gone', 'noRemote', 'empty', 'noUpstream', 'detached']) {
      vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=' + setup } })
      vi.resetModules()
      const api = await import('./gitRemote')
      const tracking = await api.loadGitTracking('甲')
      if (setup === 'normal') expect([tracking.ahead, tracking.behind]).toEqual([2, 3])
      if (setup === 'gone') expect(tracking.state).toBe('gone')
      if (setup === 'noRemote') expect(tracking.remotes).toEqual([])
      if (setup === 'empty') expect(tracking.state).toBe('unborn')
      if (setup === 'noUpstream') expect(tracking.upstream).toBeNull()
      if (setup === 'detached') expect(tracking.state).toBe('detached')
      if (tracking.remotes.length) expect((await api.previewGitFetch('甲', 'origin', '')).remote).toBe('origin')
      await expect(api.fetchGitRemote('甲', request)).rejects.toThrow('桌面')
      await expect(api.cancelGitFetch('甲', request.operationId)).rejects.toThrow('桌面')
    }
    expect(invoke).not.toHaveBeenCalled()
    vi.resetModules()
  })
})
