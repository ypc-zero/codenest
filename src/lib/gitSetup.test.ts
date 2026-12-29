import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { commitGitStaged } from './git'
import { initializeGit, inspectGitDirectory, loadGitIdentity, saveGitIdentity } from './gitSetup'

/** 所有测试都止于桌面调用边界，不访问用户配置。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 多余字段模拟外部传入值，接口只转发白名单内的参数。 */
const injected = { projectId: '错误项目', path: '其他目录', global: true, content: '不可使用' }

describe('初始化与身份桌面接口', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
    vi.stubGlobal('window', { location: { search: '' } })
  })
  afterEach(() => { vi.unstubAllGlobals() })

  it('提交分别传递暂存区版本和已确认的署名版本，保留多行说明', async () => {
    const message = '首次提交\n\n保留正文'
    await commitGitStaged('项目', '暂存区版本', message, '署名版本')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_commit_staged', {
      projectId: '项目', expected: '暂存区版本', identityExpected: '署名版本', message,
    })
  })

  it('只按项目标识预览和读取，不从前端接受任意配置范围或文件内容', async () => {
    const init = { expected: '目录', branch: '初始/测试', template: null }
    const identity = { expected: '仓库配置', name: '林知', email: 'lin@example.invalid' }
    await inspectGitDirectory('项目')
    await initializeGit('项目', { ...injected, ...init })
    await loadGitIdentity('项目')
    await saveGitIdentity('项目', { ...injected, ...identity })
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_init_preview', { projectId: '项目' }],
      ['git_initialize', { projectId: '项目', ...init }],
      ['git_identity', { projectId: '项目' }],
      ['git_save_identity', { projectId: '项目', ...identity }],
    ])
  })

  it('模板落盘的警告原样返回，身份保存失败不会再次提交', async () => {
    vi.mocked(invoke).mockResolvedValueOnce('已初始化，忽略文件已存在。').mockRejectedValueOnce('配置已改变')
    expect(await initializeGit('项目', { expected: '准备', branch: 'main', template: 'python' })).toContain('已存在')
    await expect(saveGitIdentity('项目', { expected: '旧', name: '林知', email: 'lin@example.invalid' })).rejects.toBe('配置已改变')
    expect(invoke).toHaveBeenCalledTimes(2)
  })

  it('普通浏览器和显式演示都不能初始化或保存身份', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    expect(await inspectGitDirectory('示例')).toBeNull()
    await expect(loadGitIdentity('示例')).rejects.toThrow('桌面')
    for (const setup of ['plain', 'existingIgnore', 'unborn', 'missingGit']) {
      vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=' + setup } })
      vi.resetModules()
      const api = await import('./gitSetup')
      const git = await import('./git')
      if (setup === 'unborn') {
        expect((await git.loadGitRepository('示例')).headState).toBe('unborn')
        expect((await api.loadGitIdentity('示例')).emailScope).toBe('none')
      } else {
        const preview = await api.inspectGitDirectory('示例')
        expect(preview?.kind).toBe(setup === 'missingGit' ? 'missingGit' : 'plain')
        expect(preview?.hasIgnore).toBe(setup === 'existingIgnore')
      }
      await expect(api.initializeGit('示例', { expected: '令牌', branch: 'main', template: null })).rejects.toThrow('桌面')
      await expect(api.saveGitIdentity('示例', { expected: '配置', name: '林知', email: 'lin@example.invalid' })).rejects.toThrow('桌面')
    }
    expect(invoke).not.toHaveBeenCalled()
    vi.resetModules()
  })
})
