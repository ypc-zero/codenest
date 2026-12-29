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

  it.each(['切换项目', '修正路径', '关闭重开'])('快进期间%s，迟到的错误和草稿只交给原项目与原路径', async mode => {
    const work = useGitWorkbench(() => true)
    const reopened = useGitWorkbench(() => true)
    const id = '原项目-' + mode
    const path = 'D:/旧位置'
    try {
      await work.open(id, path)
      work.message.value = '原项目草稿'
      let refuse!: (error: string) => void
      vi.mocked(fastForwardGit).mockImplementationOnce(() => new Promise((_, reject) => { refuse = reject }))
      const pending = expect(work.fastForward(request)).rejects.toThrow('原项目核对')
      await Promise.resolve()
      let opening: Promise<void> | undefined
      if (mode === '关闭重开') {
        work.dispose()
        opening = reopened.open(id, path)
        expect(reopened.repositoryLoading.value).toBe(true)
      } else {
        await work.open(mode === '切换项目' ? '另一项目' : id, mode === '修正路径' ? 'D:/新位置' : path)
        expect(work.message.value).toBe('')
        work.message.value = '不同上下文的草稿'
      }
      refuse('分支未移动，请核对暂存区')
      await pending
      if (!opening) {
        expect(work.feedback.value).toBeNull()
        expect(work.message.value).toBe('不同上下文的草稿')
        opening = reopened.open(id, path)
      }
      await opening
      expect(reopened.feedback.value).toEqual({ text: '分支未移动，请核对暂存区', error: true })
      expect(reopened.message.value).toBe('原项目草稿')
      expect(reopened.writing.value).toBeNull()
      expect(fastForwardGit).toHaveBeenCalledExactlyOnceWith(id, request)
    } finally {
      work.dispose()
      reopened.dispose()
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
