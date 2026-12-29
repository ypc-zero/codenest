import { beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'
import type { GitRepository } from '@/lib/git'
import { loadCommitDetail, loadCommitDiff, type HistoryCommit, type HistoryFile } from '@/lib/gitHistory'
import {
  previewGitAdvance, loadIncomingDiff, loadIncomingFiles, loadIncomingPage, type AdvancePreview,
} from '@/lib/gitAdvance'
import { previewGitPush, type PushPreview } from '@/lib/gitPush'
import { useGitAdvance } from './useGitAdvance'

/** 屏蔽所有原生接口，精确控制每个请求的返回顺序。 */
vi.mock('@/lib/git', () => ({ previewGit: false }))
vi.mock('@/lib/gitAdvance', () => ({
  previewGitAdvance: vi.fn(), loadIncomingDiff: vi.fn(), loadIncomingFiles: vi.fn(), loadIncomingPage: vi.fn(),
}))
vi.mock('@/lib/gitHistory', () => ({ loadCommitDetail: vi.fn(), loadCommitDiff: vi.fn() }))
vi.mock('@/lib/gitPush', () => ({ previewGitPush: vi.fn() }))

/** 第一页含合并提交。两侧用相同文件名，便于发现旧补丁错误复用。 */
const tip: HistoryCommit = { oid: '新', subject: '新提交', author: '甲', parents: ['一', '二'], date: '' }
const older: HistoryCommit = { ...tip, oid: '一', parents: ['旧'] }
const file: HistoryFile = { path: '新路径', originalPath: '旧路径', status: 'R' }
/** 当前前台标签的普通分支，写入令牌与预览确认版本必须分别核对。 */
const repo: GitRepository = { root: 'C:/甲', branch: 'main', headState: 'branch', changes: [], writeToken: '索引' }
const preview: AdvancePreview = {
  root: repo.root, branch: repo.branch, upstream: 'origin/main', ahead: 0, behind: 2, blockedReason: null,
  token: '写入版本', comparison: { head: '旧', target: '新', base: '旧', version: '比较版本' },
}
/** 本地 main 跟踪不同名的分支，推送比较使用反向的端点；分叉时两个方向的提交总数不同。 */
const outgoing: PushPreview = {
  ...preview, upstream: 'mirror/release', remote: 'mirror', destination: 'refs/heads/release', endpoint: 'SSH · git.example',
  ahead: 2, behind: 0, comparison: { head: '旧', target: '新', base: '旧', version: '推送比较版本' },
}

/** 每个用例单独管理项目、标签和焦点事件，退出时停止观察。 */
function setup() {
  const scope = effectScope()
  const project = ref({ id: '甲', path: repo.root })
  const active = ref(true)
  const repository = ref<GitRepository | null>(repo)
  const updating = ref(false)
  const revision = ref(0)
  const fastForward = vi.fn(async () => {})
  const synchronize = vi.fn(async () => { ++revision.value })
  const state = scope.run(() => useGitAdvance({
    project: () => project.value, active: () => active.value, repository, updating, revision, synchronize, fastForward,
  }))!
  return { state, project, active, repository, updating, revision, synchronize, fastForward, dispose: () => scope.stop() }
}

describe('上游与推送预览和确认', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(previewGitAdvance).mockResolvedValue(preview)
    vi.mocked(previewGitPush).mockResolvedValue(outgoing)
    vi.mocked(loadIncomingPage).mockResolvedValue({ commits: [tip, older], hasMore: false })
    vi.mocked(loadIncomingFiles).mockResolvedValue([file])
    vi.mocked(loadIncomingDiff).mockResolvedValue({ kind: 'patch', content: '整批变化' })
    vi.mocked(loadCommitDetail).mockImplementation(async (_, oid, parent) => ({
      oid, parent, parents: tip.parents, files: [file], message: '详情',
    }))
    vi.mocked(loadCommitDiff).mockResolvedValue({ kind: 'patch', content: '逐次变化' })
  })

  it('推送只按本地独有总数分页，复用净变化与父提交查询，重新预览不切换方向', async () => {
    /** 与快进共用一份弹窗状态，便于验证关闭后再次打开不会串用目标。 */
    const { state, fastForward, synchronize, dispose } = setup()
    vi.mocked(loadIncomingPage).mockResolvedValueOnce({ commits: [tip], hasMore: true })
      .mockResolvedValueOnce({ commits: [older], hasMore: false })
    await state.inspect(false, 'push')
    expect(previewGitPush).toHaveBeenCalledExactlyOnceWith('甲', repo.writeToken)
    expect(previewGitAdvance).not.toHaveBeenCalled()
    expect(state.total.value).toBe(2)
    expect(state.pushSummary.value).toContain('本地领先')
    expect(state.pushPreview.value?.destination).toBe('refs/heads/release')
    expect(loadIncomingFiles).toHaveBeenCalledExactlyOnceWith('甲', outgoing.comparison)
    await state.more()
    expect(loadIncomingPage).toHaveBeenLastCalledWith('甲', outgoing.comparison, 1, 60)
    expect(state.commits.value).toEqual([tip, older])
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenCalledExactlyOnceWith('甲', outgoing.comparison, file)
    await state.commit.selectCommit(tip, '二')
    await state.showFile(file)
    expect(loadCommitDiff).toHaveBeenCalledExactlyOnceWith('甲', tip.oid, '二', file)
    await state.inspect(true)
    expect(synchronize).toHaveBeenCalledOnce()
    expect(previewGitPush).toHaveBeenCalledTimes(2)
    expect(state.canAdvance.value).toBe(false)
    state.close()
    await state.inspect()
    expect(state.outgoing.value).toBe(false)
    expect(state.pushPreview.value).toBeNull()
    expect(state.canAdvance.value).toBe(true)
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it.each([
    [2, 3, '分叉'], [0, 3, '落后'], [0, 0, '已同步'],
  ] as const)('本地独有 %i、上游独有 %i 时给出推送受阻原因，禁止混用快进入口', async (ahead, behind, reason) => {
    /** 即使异常响应携带写入令牌，前端仍应以真实的提交关系为准。 */
    const { state, fastForward, dispose } = setup()
    vi.mocked(previewGitPush).mockResolvedValueOnce({ ...outgoing, ahead, behind,
      comparison: { ...outgoing.comparison, base: ahead ? '共同祖先' : '新' } })
    await state.inspect(false, 'push')
    expect(state.pushSummary.value).toContain(reason)
    expect(state.commits.value).toHaveLength(ahead)
    expect(loadIncomingFiles).toHaveBeenCalledTimes(ahead ? 1 : 0)
    expect(loadIncomingPage).toHaveBeenCalledTimes(ahead ? 1 : 0)
    state.review()
    expect(state.confirming.value).toBe(false)
    await state.confirm()
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('只有提交历史可读时不拼凑净变化，分叉无共同祖先仍可查看本地独有提交', async () => {
    /** 两侧没有唯一共同祖先，原生端没有给出文件比较起点。 */
    const { state, dispose } = setup()
    vi.mocked(previewGitPush).mockResolvedValueOnce({ ...outgoing, behind: 1, token: null,
      comparison: { ...outgoing.comparison, base: null } })
    await state.inspect(false, 'push')
    expect(loadIncomingFiles).not.toHaveBeenCalled()
    expect(state.net.value).toBeNull()
    await state.commit.selectCommit(state.commits.value[0])
    expect(state.files.value).toEqual([file])
    dispose()
  })

  it('打开只读，整批比较与合并父提交各自使用确定的端点，关闭清除选择', async () => {
    const { state, fastForward, dispose } = setup()
    await state.inspect()
    expect(loadIncomingPage).toHaveBeenCalledWith('甲', preview.comparison, 0, 60)
    expect(loadIncomingFiles).toHaveBeenCalledWith('甲', preview.comparison)
    expect(loadIncomingDiff).not.toHaveBeenCalled()
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenCalledWith('甲', preview.comparison, file)
    await state.commit.selectCommit(tip, '二')
    expect(state.commit.diff.value).toBeNull()
    await state.showFile(file)
    expect(loadCommitDiff).toHaveBeenCalledWith('甲', '新', '二', file)
    state.commit.clearCommit()
    await state.showFile(file)
    expect(state.commit.diff.value?.content).toBe('整批变化')
    state.close()
    expect(state.preview.value).toBeNull()
    expect(state.commit.file.value).toBeNull()
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('追加提交失败保留已读详情，重试同一页，确认前必须恢复可用状态', async () => {
    const { state, dispose } = setup()
    vi.mocked(loadIncomingPage).mockResolvedValueOnce({ commits: [tip], hasMore: true })
      .mockRejectedValueOnce('临时失败').mockResolvedValueOnce({ commits: [older], hasMore: false })
    await state.inspect()
    await state.commit.selectCommit(tip)
    await state.more()
    expect(state.pageError.value).toBe('临时失败')
    expect(state.canAdvance.value).toBe(false)
    await state.more()
    expect(state.commits.value).toEqual([tip, older])
    expect(state.commit.selected.value).toBe(tip)
    expect(loadIncomingPage).toHaveBeenLastCalledWith('甲', preview.comparison, 1, 60)
    expect(state.canAdvance.value).toBe(true)
    dispose()
  })

  it('显式进入和撤销二次确认，重复点击仅一次原生写入', async () => {
    const { state, fastForward, dispose } = setup()
    await state.inspect()
    await state.confirm()
    state.review()
    state.back()
    await state.confirm()
    expect(fastForward).not.toHaveBeenCalled()
    state.review()
    const writing = state.confirm()
    state.close()
    expect(state.opened.value && state.applying.value).toBe(true)
    await Promise.all([writing, state.confirm()])
    expect(fastForward).toHaveBeenCalledExactlyOnceWith({ expected: '索引', token: '写入版本', target: '新' })
    expect(state.opened.value).toBe(false)
    dispose()
  })

  it('旧比较被拒后须重新读工作台和预览，不能自动重新确认', async () => {
    const { state, fastForward, synchronize, dispose } = setup()
    fastForward.mockRejectedValueOnce('上游已变化')
    await state.inspect()
    state.review()
    await state.confirm()
    expect(state.problem.value).toContain('上游已变化')
    expect(state.preview.value).toBeNull()
    await state.inspect(true)
    expect(synchronize).toHaveBeenCalledOnce()
    expect(state.canAdvance.value).toBe(true)
    await state.confirm()
    expect(fastForward).toHaveBeenCalledOnce()
    dispose()
  })

  it.each(['分叉', '缺少令牌', '非直接祖先', '没有共同祖先', '暂存', '同步'])('只读原因 %s 不能进入写入', async reason => {
    const { state, fastForward, dispose } = setup()
    vi.mocked(previewGitAdvance).mockResolvedValueOnce({
      ...preview, token: reason === '缺少令牌' ? null : preview.token, ahead: reason === '分叉' ? 1 : 0,
      behind: reason === '同步' ? 0 : 2, blockedReason: reason === '暂存' ? '有暂存内容' : null,
      comparison: { ...preview.comparison, base: reason === '没有共同祖先' ? null : reason === '非直接祖先' ? '其他' : '旧' },
    })
    await state.inspect()
    if (reason === '没有共同祖先') expect(loadIncomingFiles).not.toHaveBeenCalled()
    if (reason === '同步') expect(loadIncomingPage).not.toHaveBeenCalled()
    state.review()
    await state.confirm()
    expect(state.confirming.value).toBe(false)
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('刷新和确认在同一调用栈时，监听器执行前也不能确认旧引用', async () => {
    const { state, revision, fastForward, dispose } = setup()
    await state.inspect()
    state.review()
    expect(state.confirming.value).toBe(true)
    revision.value++
    // 不等待 nextTick。确认入口必须同步核对预览时的刷新序号。
    const attempted = state.confirm()
    expect(state.canAdvance.value).toBe(false)
    expect(fastForward).not.toHaveBeenCalled()
    await attempted
    expect(state.problem.value).toContain('重新预览')
    expect(state.confirming.value).toBe(false)
    dispose()
  })

  it('焦点刷新和切换标签作废确认与迟到的补丁', async () => {
    const { state, revision, active, fastForward, dispose } = setup()
    await state.inspect()
    let finish!: () => void
    vi.mocked(loadIncomingDiff).mockImplementationOnce(() => new Promise(resolve => {
      finish = () => resolve({ kind: 'patch', content: '上次查看的内容' })
    }))
    const pending = state.showFile(file)
    state.review()
    revision.value++
    await nextTick()
    expect(state.confirming.value).toBe(false)
    expect(state.preview.value).toBeNull()
    await state.confirm()
    await state.inspect(true)
    state.review()
    active.value = false
    finish()
    await pending
    expect(state.opened.value).toBe(false)
    expect(state.commit.diff.value).toBeNull()
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('清单失败可恢复；工作树忙碌或当前索引过期时不确认', async () => {
    const { state, updating, repository, fastForward, dispose } = setup()
    vi.mocked(loadIncomingFiles).mockRejectedValueOnce('读取失败')
    await state.inspect()
    expect(state.listError.value).toBe('读取失败')
    expect(state.canAdvance.value).toBe(false)
    await state.listFiles()
    expect(state.canAdvance.value).toBe(true)
    state.review()
    updating.value = true
    await state.confirm()
    updating.value = false
    repository.value = { ...repo, writeToken: '其他索引' }
    await state.confirm()
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('项目路径变化、相同令牌下刷新上游都不会让迟到的预检重新开放确认', async () => {
    const { state, revision, project, dispose } = setup()
    for (const change of [() => { project.value.path = 'E:/新位置' }, () => { ++revision.value }]) {
      let finish!: () => void
      vi.mocked(previewGitAdvance).mockImplementationOnce(() => new Promise(resolve => {
        finish = () => resolve(preview)
      }))
      const pending = state.inspect()
      change()
      finish()
      await pending
      expect(state.canAdvance.value).toBe(false)
      expect(state.preview.value).toBeNull()
    }
    expect(loadIncomingPage).not.toHaveBeenCalled()
    dispose()
  })
})
