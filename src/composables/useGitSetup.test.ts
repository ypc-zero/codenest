import { beforeEach, describe, expect, it, vi } from 'vitest'
import { loadGitRepository, setGitStaged, type GitRepository } from '@/lib/git'
import {
  initializeGit, inspectGitDirectory, saveGitIdentity, type GitDirectory, type GitIdentity,
} from '@/lib/gitSetup'
import { useGitWorkbench } from './useGitWorkbench'

/** 控制原生命令返回顺序，验证切仓和写入边界，无需真实磁盘。 */
vi.mock('@/lib/git', () => ({ previewGit: false, loadGitRepository: vi.fn(), setGitStaged: vi.fn() }))
vi.mock('@/lib/gitSetup', () => ({ initializeGit: vi.fn(), inspectGitDirectory: vi.fn(), saveGitIdentity: vi.fn() }))

/** 带有一份暂存文件的空仓库，初次提交前不允许自动调整索引。 */
const repo: GitRepository = {
  root: 'D:/项目', branch: 'main', headState: 'unborn', writeToken: '索引',
  changes: [{ path: '说明.md', layer: 'staged', originalPath: null, status: 'A' }],
}
/** 用户点选初始化前看到的目标和原生版本。 */
const plain: GitDirectory = { kind: 'plain', path: repo.root, defaultBranch: 'main', hasIgnore: false, token: '目录', message: '' }
/** 初始化选择只包含令牌、分支与模板。 */
const request = { expected: plain.token, branch: '起始分支', template: 'node' }
/** 只写当前仓库的身份请求。 */
const person = { name: '林知', email: 'lin@example.invalid', expected: '配置版本' }
/** 原生保存后读回的新身份版本。 */
const saved: GitIdentity = { root: repo.root, ...person, token: '新配置', warning: null, nameScope: 'local', emailScope: 'local' }

/** 在任意时刻恢复原生回调，使测试不依赖定时器。 */
function deferred<T>() {
  let resolve!: (value: T) => void
  const promise = new Promise<T>(accept => { resolve = accept })
  return { promise, resolve }
}

describe('从普通目录进入本地 Git 工作台', () => {
  beforeEach(() => { vi.resetAllMocks() })

  it('已有仓库无需诊断，目录检查晚于切换时不能覆盖新仓库', async () => {
    const check = deferred<GitDirectory>()
    vi.mocked(loadGitRepository).mockRejectedValueOnce('非仓库').mockResolvedValueOnce(repo)
    vi.mocked(inspectGitDirectory).mockReturnValueOnce(check.promise)
    const view = useGitWorkbench()
    const first = view.open('旧项目')
    await vi.waitFor(() => expect(inspectGitDirectory).toHaveBeenCalledTimes(1))
    await view.open('新项目')
    check.resolve(plain)
    await first
    expect(view.directory.value).toBeNull()
    expect(view.repository.value?.root).toBe(repo.root)
    expect(inspectGitDirectory).toHaveBeenCalledTimes(1)
    expect(await view.initialize(request)).toBe(false)
    expect(initializeGit).not.toHaveBeenCalled()
  })

  it.each(['bare', 'missingGit', 'unavailable', 'blocked', 'repository'] as const)('目录状态 %s 禁止写入', async kind => {
    vi.mocked(loadGitRepository).mockRejectedValueOnce('状态读取失败')
    vi.mocked(inspectGitDirectory).mockResolvedValueOnce({ ...plain, kind })
    const view = useGitWorkbench()
    await view.open('目录')
    expect(view.directory.value?.kind).toBe(kind === 'repository' ? undefined : kind)
    expect(view.repositoryError.value).toBe('状态读取失败')
    expect(await view.initialize(request)).toBe(false)
    expect(initializeGit).not.toHaveBeenCalled()
  })

  it('已有忽略文件和过期令牌均不能继续，隐藏标签也不能初始化', async () => {
    let visible = true
    vi.mocked(loadGitRepository).mockRejectedValueOnce('普通目录')
    vi.mocked(inspectGitDirectory).mockResolvedValueOnce({ ...plain, hasIgnore: true })
    const view = useGitWorkbench(() => visible)
    await view.open('忽略')
    await view.initialize(request)
    await view.initialize({ ...request, expected: '过期', template: null })
    visible = false
    await view.initialize({ ...request, template: null })
    expect(initializeGit).not.toHaveBeenCalled()
    view.dispose()
  })

  it('初始化只写一次，模板被抢占后保留警告且读回空仓，不会自动暂存', async () => {
    const init = deferred<string | null>()
    vi.mocked(loadGitRepository).mockRejectedValueOnce('普通目录').mockResolvedValueOnce({ ...repo, changes: [] })
    vi.mocked(inspectGitDirectory).mockResolvedValueOnce(plain)
    vi.mocked(initializeGit).mockReturnValueOnce(init.promise)
    const view = useGitWorkbench()
    await view.open('目标')
    expect(initializeGit).not.toHaveBeenCalled()
    const first = view.initialize(request)
    expect(await view.initialize(request)).toBe(false)
    expect(view.writing.value).toBe('initialize')
    init.resolve('已创建仓库，但忽略文件已存在。')
    await first
    expect(initializeGit).toHaveBeenCalledExactlyOnceWith('目标', request)
    expect(view.directory.value).toBeNull()
    expect(view.repository.value?.headState).toBe('unborn')
    expect(view.feedback.value?.text).toContain('忽略文件')
    expect(view.feedback.value?.error).toBe(true)
    expect(setGitStaged).not.toHaveBeenCalled()
  })

  it.each([
    ['d:\\项目\\子项目\\', true, true],
    ['D:/项目/', true, true],
    ['D:/项目二', true, false],
    ['D:/项目/后台', false, false],
  ] as const)('父目录建仓完成后按目录边界和可见性核对 %s', async (path, visible, affected) => {
    const init = deferred<string | null>()
    vi.mocked(loadGitRepository).mockRejectedValueOnce('父目录').mockRejectedValueOnce('子项目').mockResolvedValue(repo)
    vi.mocked(inspectGitDirectory).mockResolvedValueOnce(plain).mockResolvedValueOnce({ ...plain, path })
    vi.mocked(initializeGit).mockReturnValueOnce(init.promise)
    let parentVisible = true
    const parent = useGitWorkbench(() => parentVisible)
    const child = useGitWorkbench(() => visible)
    try {
      await parent.open('父目录')
      const pending = parent.initialize(request)
      parentVisible = false
      await child.open('其他标签')
      expect(child.directory.value?.kind).toBe('plain')
      init.resolve(null)
      await pending
      expect(child.repository.value?.root).toBe(affected ? repo.root : undefined)
      expect(child.directory.value?.kind).toBe(affected ? undefined : 'plain')
      expect(vi.mocked(loadGitRepository).mock.calls.filter(([id]) => id === '其他标签')).toHaveLength(affected ? 2 : 1)
      expect(initializeGit).toHaveBeenCalledExactlyOnceWith('父目录', request)
    } finally {
      parent.dispose()
      child.dispose()
    }
  })

  it('外部建仓使旧预览过期时用真实状态替代确认页，不自动重试', async () => {
    vi.mocked(loadGitRepository).mockRejectedValueOnce('普通目录').mockResolvedValueOnce(repo)
    vi.mocked(inspectGitDirectory).mockResolvedValueOnce(plain)
    vi.mocked(initializeGit).mockRejectedValueOnce('目录已变化')
    const view = useGitWorkbench()
    await view.open('变更')
    expect(await view.initialize(request)).toBe(false)
    expect(view.feedback.value?.text).toBe('目录已变化')
    expect(view.repository.value?.branch).toBe('main')
    expect(initializeGit).toHaveBeenCalledTimes(1)
  })

  it('保存身份期间阻止同树暂存，成功后保留提交草稿和索引，不能向错误仓库保存', async () => {
    const task = deferred<GitIdentity>()
    vi.mocked(loadGitRepository).mockResolvedValue(repo)
    vi.mocked(saveGitIdentity).mockReturnValueOnce(task.promise)
    const first = useGitWorkbench()
    const second = useGitWorkbench()
    await first.open('身份根目录')
    await second.open('身份子目录')
    first.message.value = '首次提交草稿'
    await expect(first.saveIdentity('其他仓库', person)).rejects.toThrow('仓库已变化')
    const pending = first.saveIdentity(repo.root, person)
    expect(second.peerWriting.value).toBe(true)
    await second.toggleStaged(second.repository.value!.changes[0])
    expect(setGitStaged).not.toHaveBeenCalled()
    task.resolve(saved)
    expect(await pending).toEqual(saved)
    expect(saveGitIdentity).toHaveBeenCalledExactlyOnceWith('身份根目录', person)
    expect(first.message.value).toBe('首次提交草稿')
    expect(first.stagedCount.value).toBe(1)
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
  })

  it('配置占用时保留提交草稿并重读工作树', async () => {
    vi.mocked(loadGitRepository).mockResolvedValue(repo)
    vi.mocked(saveGitIdentity).mockRejectedValueOnce('配置锁已存在')
    const view = useGitWorkbench()
    await view.open('身份失败')
    view.message.value = '草稿'
    await expect(view.saveIdentity(repo.root, person)).rejects.toThrow('配置锁已存在')
    expect(view.message.value).toBe('草稿')
    expect(view.stagedCount.value).toBe(1)
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
  })
})
