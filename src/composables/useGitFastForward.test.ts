import { beforeEach, describe, expect, it, vi } from 'vitest'
import { loadGitRepository, setGitStaged, type GitRepository } from '@/lib/git'
import { fastForwardGit } from '@/lib/gitAdvance'
import { useGitWorkbench } from './useGitWorkbench'

/** 仅模拟工作台调用，覆盖同树标签互斥和写入结果的前端处理。 */
vi.mock('@/lib/git', () => ({ loadGitRepository: vi.fn(), setGitStaged: vi.fn(), previewGit: false }))
vi.mock('@/lib/gitAdvance', () => ({ fastForwardGit: vi.fn() }))

/** 共享工作树中的无关未跟踪文件在快进后仍应存在。 */
const initial: GitRepository = {
  root: 'D:/同一棵树', headState: 'branch', branch: 'main', writeToken: '原始版本',
  changes: [{ layer: 'untracked', status: '?', path: '草稿', originalPath: null }],
}
const updated: GitRepository = { ...initial, writeToken: '新版本' }
/** 已通过预检并经用户明确确认的请求。 */
const request = { expected: '原始版本', token: '确认版本', target: '1234567890' }

describe('工作台快进与跨标签同步', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(loadGitRepository).mockResolvedValue(initial)
  })

  it('互斥到原生写入完成，成功后两标签各自读回并保留草稿', async () => {
    const first = useGitWorkbench(() => true)
    const second = useGitWorkbench(() => true)
    try {
      await first.open('根')
      await second.open('子目录')
      first.message.value = '根目录的说明'
      second.message.value = '子目录的说明'
      let finish!: () => void
      vi.mocked(fastForwardGit).mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(null) }))
      const pending = first.fastForward(request)
      await expect(first.fastForward(request)).rejects.toThrow('正在更新')
      await expect(second.fastForward(request)).rejects.toThrow('正在更新')
      expect(second.peerWriting.value).toBe(true)
      await second.toggleStaged(second.repository.value!.changes[0])
      expect(setGitStaged).not.toHaveBeenCalled()
      vi.mocked(loadGitRepository).mockResolvedValue(updated)
      finish()
      await pending
      expect(fastForwardGit).toHaveBeenCalledExactlyOnceWith('根', request)
      expect(first.repository.value).toEqual(updated)
      expect(second.repository.value).toEqual(updated)
      expect(first.historyRevision.value).toBe(1)
      expect(second.historyRevision.value).toBe(1)
      expect(first.message.value).toBe('根目录的说明')
      expect(second.message.value).toBe('子目录的说明')
      expect(first.feedback.value?.text).toContain('12345678')
    } finally {
      first.dispose()
      second.dispose()
    }
  })

  it('已抵达目标且钩子有警告时完成确认，在工作台保留核对提示', async () => {
    const work = useGitWorkbench()
    await work.open('钩子')
    vi.mocked(loadGitRepository).mockResolvedValue(updated)
    vi.mocked(fastForwardGit).mockResolvedValueOnce('已快进，请核对钩子')
    await work.fastForward(request)
    expect(work.feedback.value).toEqual({ text: '已快进，请核对钩子', error: true })
    expect(work.repository.value).toEqual(updated)
    expect(work.historyRevision.value).toBe(1)
    work.dispose()
  })

  it('过期或后台确认不发出命令，原生拒绝后读回且不重试', async () => {
    let visible = false
    const work = useGitWorkbench(() => visible)
    await work.open('拒绝')
    await expect(work.fastForward(request)).rejects.toThrow('变化')
    visible = true
    await expect(work.fastForward({ ...request, expected: '错误' })).rejects.toThrow('变化')
    await expect(work.fastForward({ ...request, token: '' })).rejects.toThrow('变化')
    expect(fastForwardGit).not.toHaveBeenCalled()
    work.message.value = '拒绝时保留'
    vi.mocked(fastForwardGit).mockRejectedValueOnce('上游已移动')
    await expect(work.fastForward(request)).rejects.toThrow('上游已移动')
    expect(fastForwardGit).toHaveBeenCalledOnce()
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
    expect(work.historyRevision.value).toBe(1)
    expect(work.message.value).toBe('拒绝时保留')
    expect(work.writing.value).toBeNull()
    work.dispose()
  })
})
