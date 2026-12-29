import { beforeEach, describe, expect, it, vi } from 'vitest'
import { loadGitRepository, setGitStaged, type GitRepository } from '@/lib/git'
import { fetchGitRemote, type FetchRequest } from '@/lib/gitRemote'
import { useGitWorkbench } from './useGitWorkbench'

/** 屏蔽所有原生写入。远端获取和本地暂存通过同一层工作台保护。 */
vi.mock('@/lib/git', () => ({ loadGitRepository: vi.fn(), setGitStaged: vi.fn(), previewGit: false }))
vi.mock('@/lib/gitRemote', () => ({ fetchGitRemote: vi.fn() }))

/** 上游发生变化时，工作树根、HEAD 和未暂存文件应该保持原值。 */
const current: GitRepository = {
  root: 'D:/远端样本', branch: 'main', headState: 'branch', writeToken: '原索引',
  changes: [{ path: '工作区文件', status: 'M', layer: 'unstaged', originalPath: null }],
}
/** 用户明确确认的版本和远端，一次调用只有一个请求标识。 */
const request: FetchRequest = { expected: '原索引', token: '版本', operationId: '本次获取', remote: 'origin' }

describe('工作台的获取互斥与结果同步', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(loadGitRepository).mockResolvedValue(current)
  })

  it('隐藏、过期、未确认或重复请求不得启动额外的获取', async () => {
    let visible = true
    const view = useGitWorkbench(() => visible)
    await view.open('甲')
    await expect(view.fetchRemote({ ...request, expected: '过期' })).rejects.toThrow('变化')
    await expect(view.fetchRemote({ ...request, token: '' })).rejects.toThrow('变化')
    visible = false
    await expect(view.fetchRemote(request)).rejects.toThrow('变化')
    expect(fetchGitRemote).not.toHaveBeenCalled()
    view.dispose()
  })

  it('正在获取时同树标签不能暂存，完成后同步前台与已读历史，保留各自的草稿', async () => {
    let finish!: () => void
    vi.mocked(fetchGitRemote).mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    const first = useGitWorkbench(() => true)
    const peer = useGitWorkbench(() => true)
    try {
      await first.open('根项目')
      await peer.open('子项目')
      first.message.value = '原说明'
      peer.message.value = '子说明'
      const pending = first.fetchRemote(request)
      await expect(first.fetchRemote(request)).rejects.toThrow('正在')
      expect(peer.peerWriting.value).toBe(true)
      await peer.toggleStaged(peer.repository.value!.changes[0])
      expect(setGitStaged).not.toHaveBeenCalled()
      finish()
      await pending
      expect(fetchGitRemote).toHaveBeenCalledExactlyOnceWith('根项目', request)
      expect(first.historyRevision.value).toBe(1)
      expect(peer.historyRevision.value).toBe(1)
      expect(first.message.value).toBe('原说明')
      expect(peer.message.value).toBe('子说明')
      expect(first.repository.value).toEqual(current)
      expect(first.feedback.value?.text).toContain('origin')
      expect(loadGitRepository).toHaveBeenCalledTimes(4)
    } finally {
      peer.dispose()
      first.dispose()
    }
  })

  it.each(['网络不可用', '获取已取消', '认证失败'])('遇到%s时只重读本地状态，可以手动再次确认', async reason => {
    vi.mocked(fetchGitRemote).mockRejectedValueOnce(reason)
    const view = useGitWorkbench()
    await view.open('失败')
    view.message.value = '仍要保留'
    await expect(view.fetchRemote(request)).rejects.toThrow(reason)
    expect(view.feedback.value).toEqual({ text: reason, error: true })
    expect(view.writing.value).toBeNull()
    expect(view.historyRevision.value).toBe(1)
    expect(view.message.value).toBe('仍要保留')
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
    expect(fetchGitRemote).toHaveBeenCalledTimes(1)
    await view.fetchRemote({ ...request, operationId: '再次确认' })
    expect(fetchGitRemote).toHaveBeenCalledTimes(2)
  })

  it('获取期间切换到其他项目，迟到的结果不能清空新项目提示或草稿', async () => {
    let finish!: () => void
    vi.mocked(fetchGitRemote).mockImplementationOnce(() => new Promise(resolve => { finish = resolve }))
    const view = useGitWorkbench()
    await view.open('上一个')
    const pending = view.fetchRemote(request)
    vi.mocked(loadGitRepository).mockResolvedValueOnce({ ...current, root: 'D:/其他' })
    await view.open('新项目')
    view.message.value = '新项目草稿'
    finish()
    await expect(pending).rejects.toThrow('变化')
    expect(view.feedback.value).toBeNull()
    expect(view.message.value).toBe('新项目草稿')
  })
})
