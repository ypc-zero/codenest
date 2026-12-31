import { beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'
import { invoke, isTauri } from '@tauri-apps/api/core'
import type { GitMergePreview } from '@/lib/gitMerge'
import type { GitRepository } from '@/lib/git'
import { loadCommitDetail, loadCommitDiff, type HistoryCommit, type HistoryFile, type HistoryPage } from '@/lib/gitHistory'
import {
  previewGitAdvance, previewGitBranch, loadIncomingDiff, loadIncomingFiles, loadIncomingPage, type AdvancePreview,
} from '@/lib/gitAdvance'
import { cancelGitPush, previewGitPublish, previewGitPush, type PublishRequest, type PushPreview, type PushRequest } from '@/lib/gitPush'
import { useGitAdvance } from './useGitAdvance'

/** 屏蔽所有原生接口，精确控制每个请求的返回顺序。 */
vi.mock('@/lib/git', () => ({ previewGit: false }))
vi.mock('@tauri-apps/api/core', () => ({ isTauri: vi.fn(), invoke: vi.fn() }))
vi.mock('@/lib/gitAdvance', () => ({
  previewGitAdvance: vi.fn(), previewGitBranch: vi.fn(), loadIncomingDiff: vi.fn(), loadIncomingFiles: vi.fn(), loadIncomingPage: vi.fn(),
}))
vi.mock('@/lib/gitHistory', () => ({ loadCommitDetail: vi.fn(), loadCommitDiff: vi.fn() }))
vi.mock('@/lib/gitPush', () => ({ previewGitPush: vi.fn(), previewGitPublish: vi.fn(), cancelGitPush: vi.fn() }))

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
/** 推送确认必须展示同一仓库内两个完整、不同的提交标识。 */
const upstreamOid = '1'.repeat(40)
/** 本地最新提交也用于核对预览返回的第一页，避免对其他端点的提交清单放行。 */
const localTip: HistoryCommit = { ...tip, oid: '2'.repeat(40) }
/** 本地 main 跟踪不同名的分支，推送比较使用反向的端点；分叉时两个方向的提交总数不同。 */
const outgoing: PushPreview = {
  ...preview, upstream: 'mirror/release', remote: 'mirror', destination: 'refs/heads/release', endpoint: 'SSH · git.example',
  ahead: 2, behind: 0, comparison: { head: upstreamOid, target: localTip.oid, base: upstreamOid, version: '推送比较版本' },
}
/** 首次发布与普通推送使用同一本地分支，但没有上游排除项，文件从空树比较。 */
const initial: PushPreview = {
  ...outgoing, upstream: 'mirror/main', destination: 'refs/heads/main', token: '仅限发布的令牌',
  comparison: { initial: true, head: '0'.repeat(40), base: '4b825dc642cb6eb9a060e54bf8d69288fbee4904',
    target: localTip.oid, version: '首次发布比较版本' },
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
  /** 与快进、推送分别记账，确认一次只能发往对应的工作台入口。 */
  const applyMerge = vi.fn(async () => {})
  /** 只记录经两次点击交给工作台的推送请求，不触发真实进程。 */
  const pushCurrent = vi.fn<(request: PushRequest) => Promise<void>>().mockResolvedValue(undefined)
  /** 两个配置远端必须先选择一个，模拟工作台重新读取后候选名单改变。 */
  const publishRemotes = ref(['origin', 'mirror'])
  /** 刷新仓库时复用已有的跟踪查询，在其完成前不能按旧选择预检。 */
  const waitForTracking = vi.fn(async () => {})
  /** 单独记录发布入口，检测令牌是否串用到普通推送或快进。 */
  const publishBranch = vi.fn<(request: PublishRequest) => Promise<void>>().mockResolvedValue(undefined)
  const synchronize = vi.fn(async () => { ++revision.value })
  const state = scope.run(() => useGitAdvance({
    project: () => project.value, active: () => active.value, repository, updating, revision, synchronize, fastForward, pushCurrent,
    applyMerge, publishRemotes, waitForTracking, publishBranch,
  }))!
  return { state, project, active, repository, updating, revision, synchronize, fastForward, pushCurrent,
    applyMerge, publishRemotes, waitForTracking, publishBranch, dispose: () => scope.stop() }
}

/** 在不使用计时器的情况下分别控制推送、取消和加载的返回顺序，复现迟到的响应。 */
function deferred<T>() {
  /** 用例主动完成一次原生请求。 */
  let finish!: (value: T) => void
  /** 用例主动模拟桌面端返回的中文拒绝原因。 */
  let refuse!: (reason: string) => void
  /** 交给被测控制器等待的同一轮请求。 */
  const promise = new Promise<T>((resolve, reject) => { finish = resolve; refuse = reject })
  return { promise, finish, refuse }
}

/** 预检仅发一次，两个入口返回同一对镜像范围。刻意保留异常写入令牌，检验分叉本身能否阻止写入。 */
function mockDivergence(base: string | null = '3'.repeat(40)) {
  /** 本地独有两条提交，第一页是一个可切换父节点的合并。 */
  const local = { ...outgoing.comparison, base }
  /** 上游仅有一条提交，排除项与本地端点正好相反。 */
  const upstream = { head: local.target, target: local.head, base, version: '上游只读范围' }
  /** 与本地使用同一文件名，测试不得按路径复用另一侧的差异。 */
  const upstreamTip = { ...tip, oid: upstreamOid, subject: '上游单次变更' }
  /** 快进入口只返回上游关系，不必知道远端地址或推送配置。 */
  const advance = { ...preview, ahead: 2, behind: 1, comparison: upstream, reverse: local }
  /** 同一张提交图从推送入口打开时默认本地，仍然不允许确认。 */
  const push = { ...outgoing, ahead: 2, behind: 1, comparison: local, reverse: upstream }
  vi.mocked(previewGitAdvance).mockResolvedValue(advance)
  vi.mocked(previewGitPush).mockResolvedValue(push)
  vi.mocked(loadIncomingPage).mockImplementation(async (_, comparison, offset) => {
    if (comparison === upstream) return { commits: [upstreamTip], hasMore: false }
    if (comparison !== local) throw new Error('使用了未签发的比较范围')
    return { commits: [offset ? older : localTip], hasMore: !offset }
  })
  return { local, upstream, upstreamTip, advance, push }
}

/** 与 mockDivergence 的主比较对应。故意让冲突没有路径，不能从列表长度推断结果。 */
const conflict: GitMergePreview = {
  root: repo.root, branch: repo.branch, upstream: preview.upstream, head: localTip.oid, target: upstreamOid,
  base: '3'.repeat(40), outcome: 'conflict', paths: [], truncated: false, reason: null,
}

/** 由后端核实的两组不同身份，确认令牌不能来自快进或比较版本。 */
const confirmation = { token: '合并专用', message: '合并 origin/main', author: '甲 <a@example.org>', committer: '乙 <b@example.org>' }

describe('上游与推送预览和确认', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
    vi.mocked(cancelGitPush).mockResolvedValue(true)
    vi.mocked(previewGitAdvance).mockResolvedValue(preview)
    vi.mocked(previewGitPush).mockResolvedValue(outgoing)
    vi.mocked(previewGitPublish).mockResolvedValue(initial)
    vi.mocked(loadIncomingPage).mockImplementation(async (_, comparison) => ({
      commits: [comparison.target === localTip.oid ? localTip : tip, older], hasMore: false,
    }))
    vi.mocked(loadIncomingFiles).mockResolvedValue([file])
    vi.mocked(loadIncomingDiff).mockResolvedValue({ kind: 'patch', content: '整批变化' })
    vi.mocked(loadCommitDetail).mockImplementation(async (_, oid, parent) => ({
      oid, parent, parents: tip.parents, files: [file], message: '详情',
    }))
    vi.mocked(loadCommitDiff).mockResolvedValue({ kind: 'patch', content: '逐次变化' })
  })

  it('远端跟踪引用刷新后保留原提交，旧确认与目标漂移均不能快进', async () => {
    const { state, revision, fastForward, dispose } = setup()
    /** 复用两条提交的单向样本，所选引用是来源，当前分支是接收方。 */
    const reference = 'refs/remotes/mirror/topic'
    const comparison = { ...outgoing.comparison, reference }
    const view = { ...preview, upstream: reference, comparison }
    vi.mocked(previewGitBranch).mockResolvedValue(view)
    await state.inspectBranch(reference, comparison.target)
    state.review()
    expect(state.confirming.value).toBe(true)
    revision.value++
    await state.confirm()
    expect(fastForward).not.toHaveBeenCalled()
    vi.mocked(previewGitBranch).mockResolvedValueOnce({ ...view, comparison: { ...comparison, target: '4'.repeat(40) } })
    await state.inspect(true)
    expect(state.preview.value).toBeNull()
    await state.inspect(true)
    expect(previewGitBranch).toHaveBeenLastCalledWith('甲', repo.writeToken, reference, comparison.target)
    state.review()
    await state.confirm()
    expect(fastForward).toHaveBeenCalledExactlyOnceWith({ expected: repo.writeToken, token: preview.token, reference, target: comparison.target })
    expect(previewGitAdvance).not.toHaveBeenCalled()
    expect(previewGitPush).not.toHaveBeenCalled()
    dispose()
  })

  it('当前分支单向领先时必须收到反向范围，只读展示本地独有提交与净变化', async () => {
    const { state, dispose } = setup()
    const { advance, upstream, local } = mockDivergence(upstreamOid)
    /** 故意保留快进令牌，确保领先状态不会误开放任何写入口。 */
    const reference = 'refs/heads/topic'
    const view = { ...advance, upstream: reference, behind: 0, comparison: { ...upstream, reference } }
    vi.mocked(previewGitBranch).mockResolvedValueOnce({ ...view, reverse: null }).mockResolvedValue(view)
    await state.inspectBranch(reference, upstreamOid)
    expect(state.preview.value).toBeNull()
    await state.inspect(true)
    expect(state.side.value).toBe('local')
    expect(state.commits.value).toEqual([localTip])
    expect(loadIncomingFiles).toHaveBeenCalledWith('甲', local)
    expect(state.canPreviewMerge.value || state.canConfirm.value).toBe(false)
    dispose()
  })

  it('分叉后浏览当前侧，预检与合并仍透传所选引用和主方向', async () => {
    const { state, applyMerge, dispose } = setup()
    const { advance, upstream } = mockDivergence()
    /** 保留原生签发的对象身份，模拟分页按快照读取。 */
    const reference = 'refs/heads/topic'
    const comparison = Object.assign(upstream, { reference })
    vi.mocked(previewGitBranch).mockResolvedValue({ ...advance, upstream: reference, comparison })
    vi.mocked(invoke).mockResolvedValueOnce({ ...conflict, upstream: reference, outcome: 'clean', confirmation })
    await state.inspectBranch(reference, upstreamOid)
    await state.switchSide('local')
    await state.checkMerge()
    expect(invoke).toHaveBeenCalledWith('git_merge_preview', { projectId: '甲', expected: repo.writeToken, comparison })
    state.review()
    await state.confirm()
    expect(applyMerge).toHaveBeenCalledExactlyOnceWith({ expected: repo.writeToken, comparison, token: confirmation.token })
    dispose()
  })

  it('首次发布从空树展示整批文件，翻页、查看详情和返回均不写入，确认只使用本次发布选择', async () => {
    /** 同一比较快照在首次发布中包括根提交，实际传输数量由远端协商。 */
    const { state, publishBranch, pushCurrent, fastForward, dispose } = setup()
    vi.mocked(loadIncomingPage).mockResolvedValueOnce({ commits: [localTip], hasMore: true })
      .mockResolvedValueOnce({ commits: [older], hasMore: false })
    await state.inspect(false, 'publish', 'mirror')
    expect(previewGitPublish).toHaveBeenCalledExactlyOnceWith('甲', repo.writeToken, 'mirror')
    expect(state.total.value).toBe(initial.ahead)
    expect(state.canAdvance.value || state.canPush.value).toBe(false)
    expect(state.canPublish.value).toBe(true)
    await state.more()
    expect(loadIncomingPage).toHaveBeenLastCalledWith('甲', initial.comparison, 1, 60)
    expect(loadIncomingFiles).toHaveBeenCalledExactlyOnceWith('甲', initial.comparison)
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenCalledExactlyOnceWith('甲', initial.comparison, file)
    await state.commit.selectCommit(localTip, '二')
    await state.showFile(file)
    expect(loadCommitDiff).toHaveBeenCalledExactlyOnceWith('甲', localTip.oid, '二', file)
    await state.confirm()
    state.review()
    state.back()
    await state.confirm()
    expect(publishBranch).not.toHaveBeenCalled()
    state.review()
    await Promise.all([state.confirm(), state.confirm()])
    expect(publishBranch).toHaveBeenCalledExactlyOnceWith({ expected: repo.writeToken, remote: 'mirror',
      token: initial.token, operationId: expect.any(String) })
    expect(pushCurrent).not.toHaveBeenCalled()
    expect(fastForward).not.toHaveBeenCalled()
    expect(previewGitPush).not.toHaveBeenCalled()
    expect(previewGitAdvance).not.toHaveBeenCalled()
    dispose()
  })

  it('未选择、任意输入、发布前远端被移除或由唯一变为多个时均不允许发布', async () => {
    /** 候选仅来自跟踪状态，刷新后必须重新核对原选择及手选条件。 */
    const { state, publishRemotes, publishBranch, dispose } = setup()
    for (const remote of ['', '未配置', 'https://example.invalid/仓库']) {
      await state.inspect(false, 'publish', remote)
      expect(state.problem.value).toContain('重新选择')
    }
    expect(previewGitPublish).not.toHaveBeenCalled()
    publishRemotes.value = ['mirror']
    await state.inspect(false, 'publish', 'mirror')
    state.review()
    expect(state.confirming.value).toBe(true)
    publishRemotes.value = ['mirror', 'origin']
    await state.confirm()
    expect(state.canPublish.value).toBe(false)
    await state.inspect(true)
    expect(previewGitPublish).toHaveBeenCalledOnce()
    await state.inspect(false, 'publish', 'mirror')
    state.review()
    publishRemotes.value = ['origin']
    await state.confirm()
    expect(publishBranch).not.toHaveBeenCalled()
    dispose()
  })

  it('发布预检失败后重读本地跟踪，等待期间改换分支不能沿用旧选择或令牌', async () => {
    /** 手动控制跟踪读取完成时间，避免靠等待时长推测 Vue 的更新顺序。 */
    const waiting = deferred<void>()
    /** 即使新分支仍能使用原远端，发布确认也只属于用户开窗时的分支。 */
    const { state, repository, waitForTracking, publishBranch, dispose } = setup()
    vi.mocked(previewGitPublish).mockRejectedValueOnce('发布目标不可用，请重新预览。')
    await state.inspect(false, 'publish', 'mirror')
    expect(state.problem.value).toBe('发布目标不可用，请重新预览。')
    waitForTracking.mockReturnValueOnce(waiting.promise)
    /** 重试只复核本机状态，不因预检恢复而自动写入。 */
    const refreshing = state.inspect(true)
    await nextTick()
    expect(waitForTracking).toHaveBeenCalledOnce()
    expect(previewGitPublish).toHaveBeenCalledOnce()
    waiting.finish()
    await refreshing
    expect(state.canPublish.value).toBe(true)
    expect(state.confirming.value).toBe(false)
    state.review()
    repository.value = { ...repo, branch: '其他分支' }
    await state.confirm()
    await state.inspect(true)
    expect(state.problem.value).toContain('重新选择')
    expect(previewGitPublish).toHaveBeenCalledTimes(2)
    expect(publishBranch).not.toHaveBeenCalled()
    dispose()
  })

  it.each([
    ['普通令牌', { comparison: { ...initial.comparison, initial: false } }],
    ['无初始标志', { comparison: { ...initial.comparison, initial: undefined } }],
    ['非零排除项', { comparison: { ...initial.comparison, head: upstreamOid } }],
    ['非空树基点', { comparison: { ...initial.comparison, base: upstreamOid } }],
    ['全零本地标识', { comparison: { ...initial.comparison, target: '0'.repeat(40) } }],
    ['缩略本地标识', { comparison: { ...initial.comparison, target: '12345678' } }],
    ['目标远端被替换', { remote: 'origin', upstream: 'origin/main' }],
    ['非同名目标', { destination: 'refs/heads/other' }], ['上游不符', { upstream: 'mirror/other' }],
    ['没有主机', { endpoint: '' }], ['没有令牌', { token: null }], ['后端阻止', { blockedReason: '已存在本地跟踪记录。' }],
    ['上游独有提交', { behind: 1 }], ['没有本地提交', { ahead: 0 }],
  ] as const)('首次发布收到%s时不能进入二次确认', async (_, invalid) => {
    /** 不完整响应即使附带有效令牌也不可写，不能切换到另一个方向兜底。 */
    const { state, publishBranch, pushCurrent, fastForward, dispose } = setup()
    vi.mocked(previewGitPublish).mockResolvedValueOnce({ ...initial, ...invalid })
    await state.inspect(false, 'publish', 'mirror')
    expect(state.problem.value || state.pushBlock.value).toBeTruthy()
    if (state.problem.value) expect(loadIncomingPage).not.toHaveBeenCalled()
    state.review()
    expect(state.confirming.value).toBe(false)
    await state.confirm()
    expect(publishBranch).not.toHaveBeenCalled()
    expect(pushCurrent).not.toHaveBeenCalled()
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('普通推送和快进拒绝带 initial 标志的令牌，发布确认时再次核对标志', async () => {
    /** 给可写的普通预检混入发布标志，避免其他字段不符掩盖方向校验问题。 */
    const { state, publishBranch, pushCurrent, fastForward, dispose } = setup()
    vi.mocked(previewGitPush).mockResolvedValueOnce({ ...outgoing, comparison: { ...outgoing.comparison, initial: true } })
    vi.mocked(previewGitAdvance).mockResolvedValueOnce({ ...preview, comparison: { ...preview.comparison, initial: true } })
    for (const mode of ['push', 'advance'] as const) {
      await state.inspect(false, mode)
      expect(state.problem.value).toContain('不符')
      state.review()
      await state.confirm()
    }
    expect(loadIncomingPage).not.toHaveBeenCalled()
    vi.mocked(previewGitPublish).mockResolvedValueOnce({ ...initial, comparison: { ...initial.comparison } })
    await state.inspect(false, 'publish', 'mirror')
    state.review()
    expect(state.confirming.value).toBe(true)
    state.preview.value!.comparison.initial = false
    await state.confirm()
    expect(publishBranch).not.toHaveBeenCalled()
    expect(pushCurrent).not.toHaveBeenCalled()
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('推送只按本地独有总数分页，复用净变化与父提交查询，重新预览不切换方向', async () => {
    /** 与快进共用一份弹窗状态，便于验证关闭后再次打开不会串用目标。 */
    const { state, fastForward, synchronize, dispose } = setup()
    vi.mocked(loadIncomingPage).mockResolvedValueOnce({ commits: [localTip], hasMore: true })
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
    expect(state.commits.value).toEqual([localTip, older])
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenCalledExactlyOnceWith('甲', outgoing.comparison, file)
    await state.commit.selectCommit(localTip, '二')
    await state.showFile(file)
    expect(loadCommitDiff).toHaveBeenCalledExactlyOnceWith('甲', localTip.oid, '二', file)
    await state.inspect(true)
    expect(synchronize).toHaveBeenCalledOnce()
    expect(previewGitPush).toHaveBeenCalledTimes(2)
    expect(state.canAdvance.value).toBe(false)
    expect(state.canPush.value).toBe(true)
    state.close()
    await state.inspect()
    expect(state.outgoing.value).toBe(false)
    expect(state.pushPreview.value).toBeNull()
    expect(state.canAdvance.value).toBe(true)
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('仅上游分叉可显式预检，从本地独有进入仍发送主范围和仓库版本，重试保留原选择', async () => {
    /** 样本中快进令牌非空，不能替代仓库版本，也不能用于写入。 */
    const { upstream, local } = mockDivergence()
    const { state, fastForward, pushCurrent, publishBranch, dispose } = setup()
    await state.inspect()
    await state.switchSide('local')
    await state.showFile(file)
    expect(state.comparison.value).toBe(local)
    expect(state.canPreviewMerge.value).toBe(true)
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockRejectedValueOnce('临时对象不可用').mockResolvedValueOnce(conflict)
    await state.checkMerge()
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_merge_preview', {
      projectId: '甲', expected: repo.writeToken, comparison: upstream,
    })
    expect(state.mergePanel.value).toEqual({ status: 'error', message: '临时对象不可用' })
    await state.checkMerge()
    expect(state.mergePanel.value).toEqual({ status: 'ready', result: conflict })
    state.review()
    await state.confirm()
    expect(state.canConfirm.value).toBe(false)
    expect([fastForward, pushCurrent, publishBranch].every(fn => !fn.mock.calls.length)).toBe(true)
    state.dismissMerge()
    expect(state.comparison.value).toBe(local)
    expect(state.commit.file.value).toEqual(file)
    expect(state.commit.diff.value?.content).toBe('整批变化')
    expect(previewGitAdvance).toHaveBeenCalledOnce()
    dispose()
  })

  it.each([
    { outcome: 'conflict' }, { outcome: 'blocked' }, { truncated: true }, { confirmation: undefined },
    { confirmation: null }, { confirmation: { ...confirmation, token: '  ' } },
    { confirmation: { ...confirmation, author: '只有名字' } }, { confirmation: { ...confirmation, committer: null } },
    { confirmation: { ...confirmation, message: '' } },
  ])('合并结果 %o 只能阅读，不能使用快进令牌兜底', async invalid => {
    mockDivergence()
    const { state, applyMerge, fastForward, pushCurrent, dispose } = setup()
    vi.mocked(invoke).mockResolvedValueOnce({ ...conflict, outcome: 'clean', confirmation, ...invalid })
    await state.inspect()
    await state.checkMerge()
    expect(state.mergePanel.value?.status).toBe('ready')
    state.review()
    await state.confirm()
    expect(state.confirming.value).toBe(false)
    expect([applyMerge, fastForward, pushCurrent].every(fn => !fn.mock.calls.length)).toBe(true)
    dispose()
  })

  it('完整冲突范围单独确认发起，不能混用创建提交的令牌', async () => {
    mockDivergence()
    const { state, applyMerge, dispose } = setup()
    /** 保护范围既包含冲突项，也包含自动合入的路径。 */
    const start = { token: '独立发起', paths: ['冲突文件', '自动合入'], backup: '本机备份' }
    vi.mocked(invoke).mockResolvedValueOnce({ ...conflict, paths: ['冲突文件'], start })
    await state.inspect()
    await state.checkMerge()
    expect(state.mergeDetails.value?.start).toBe(true)
    expect(applyMerge).not.toHaveBeenCalled()
    state.review()
    await state.confirm()
    expect(applyMerge).toHaveBeenCalledWith(expect.objectContaining({ token: start.token, start: true }))
    dispose()
  })

  it.each(['刷新', '新索引', '切换项目', '改路径', '隐藏标签', '其他写入', '备份', '新增改动', '切分支'])(
    '合并确认中出现%s立即作废，不能凭原预检再次写入', async change => {
      mockDivergence()
      const { state, revision, project, active, updating, repository, applyMerge, dispose } = setup()
      repository.value = { ...repo, changes: [] }
      vi.mocked(invoke).mockResolvedValueOnce({ ...conflict, outcome: 'clean', confirmation })
      await state.inspect()
      await state.checkMerge()
      state.review()
      expect(state.confirming.value).toBe(true)
      if (change === '刷新') revision.value++
      if (change === '新索引') repository.value.writeToken = '索引变化'
      if (change === '切换项目') project.value.id = '乙'
      if (change === '改路径') project.value.path = '新路径'
      if (change === '隐藏标签') active.value = false
      if (change === '其他写入') updating.value = true
      if (change === '备份') repository.value.mergeState = { phase: 'recovery' }
      if (change === '新增改动') repository.value.changes.push({ ...file, layer: 'staged' })
      if (change === '切分支') repository.value.branch = 'topic'
      expect(state.confirming.value).toBe(false)
      expect(state.mergePanel.value).toBeNull()
      await state.confirm()
      expect(applyMerge).not.toHaveBeenCalled()
      dispose()
    })

  it.each(['blur', 'visibilitychange'])('合并确认期间 %s 当场撤销令牌并清理监听', async event => {
    /** 在内存内派发失焦或隐藏事件，不依赖工作台后续的刷新通知。 */
    const target = Object.assign(new EventTarget(), { hidden: true })
    const remove = vi.spyOn(target, 'removeEventListener')
    vi.stubGlobal('window', target)
    vi.stubGlobal('document', target)
    const { state, applyMerge, dispose } = setup()
    try {
      mockDivergence()
      vi.mocked(invoke).mockResolvedValueOnce({ ...conflict, outcome: 'clean', confirmation })
      await state.inspect()
      await state.checkMerge()
      state.review()
      expect(state.confirming.value).toBe(true)
      target.dispatchEvent(new Event(event))
      expect(state.problem.value).toContain('失焦')
      expect(state.mergeDetails.value).toBeNull()
      expect(remove).toHaveBeenCalledTimes(2)
      await state.confirm()
      expect(applyMerge).not.toHaveBeenCalled()
    } finally {
      dispose()
      vi.unstubAllGlobals()
    }
  })

  it('推送分叉即使改看上游也不能预检，发布与单向快进同样拒绝', async () => {
    const { state, dispose } = setup()
    await state.inspect()
    await state.checkMerge()
    await state.inspect(false, 'publish', 'mirror')
    await state.checkMerge()
    mockDivergence()
    await state.inspect(false, 'push')
    await state.switchSide('upstream')
    expect(state.canPreviewMerge.value).toBe(false)
    await state.checkMerge()
    expect(invoke).not.toHaveBeenCalled()
    dispose()
  })

  it.each([
    ['上游短标识', localTip.oid, upstreamOid.slice(0, 8)],
    ['全零 HEAD', '0'.repeat(40), upstreamOid],
    ['对象格式混用', localTip.oid, '1'.repeat(64)],
    ['大小写不同的同一提交', 'a'.repeat(40), 'A'.repeat(40)],
  ])('主反范围相互镜像但存在%s也禁止发起预检', async (_, head, target) => {
    /** 同步替换反向端点，防止测试只覆盖了单侧失配。 */
    const { advance, upstream, local } = mockDivergence()
    vi.mocked(previewGitAdvance).mockResolvedValueOnce({
      ...advance, comparison: { ...upstream, head, target }, reverse: { ...local, head: target, target: head },
    })
    const { state, dispose } = setup()
    await state.inspect()
    // 全零 HEAD 在入口方向校验时就会被拒绝，其余异常在双向范围核验时拒绝。
    expect(state.problem.value).toContain('请重新预览')
    expect(state.preview.value).toBeNull()
    await state.checkMerge()
    expect(invoke).not.toHaveBeenCalled()
    dispose()
  })

  it('工作树原地换分支时已显示的结果立即失效，不沿用同名上游', async () => {
    mockDivergence()
    const { state, repository, dispose } = setup()
    /** 单独复制仓库，避免更改其他用例共用的默认样本。 */
    repository.value = { ...repo }
    vi.mocked(invoke).mockResolvedValueOnce(conflict)
    await state.inspect()
    await state.checkMerge()
    expect(state.mergePanel.value?.status).toBe('ready')
    repository.value.branch = 'topic'
    expect(state.mergePanel.value).toBeNull()
    expect(state.canPreviewMerge.value).toBe(false)
    dispose()
  })

  it.each(['取消显示', '关闭', '重新预览', '刷新', '切换项目', '隐藏标签', '新索引', '其他写入'])(
    '%s 使预检失效，同端点的迟到结果不能覆盖后一次检查', async change => {
      mockDivergence()
      const { state, revision, project, active, repository, updating, dispose } = setup()
      /** 将第一次响应压到第二次之后，同时检查连续点击去重。 */
      const pending = deferred<GitMergePreview>()
      vi.mocked(invoke).mockReturnValueOnce(pending.promise).mockRejectedValueOnce('第二次检查失败')
      await state.inspect()
      /** 保留原 Promise，先验证旧任务已作废，再释放回包。 */
      const first = state.checkMerge()
      await state.checkMerge()
      expect(invoke).toHaveBeenCalledOnce()
      expect(state.mergePanel.value?.status).toBe('loading')
      if (change === '取消显示') state.dismissMerge()
      if (change === '关闭') state.close()
      if (change === '重新预览') await state.inspect(true)
      if (change === '刷新') ++revision.value
      if (change === '切换项目') project.value = { id: '乙', path: repo.root }
      if (change === '隐藏标签') active.value = false
      if (change === '新索引') repository.value = { ...repo, writeToken: '新索引' }
      if (change === '其他写入') updating.value = true
      expect(state.mergePanel.value).toBeNull()
      expect(invoke).toHaveBeenCalledOnce()
      active.value = true
      updating.value = false
      if (!state.preview.value) await state.inspect()
      await state.checkMerge()
      pending.finish(conflict)
      await first
      expect(state.mergePanel.value).toEqual({ status: 'error', message: '第二次检查失败' })
      dispose()
    })

  it('取消后的错误也不能覆盖无唯一共同祖先的受阻结果', async () => {
    mockDivergence(null)
    const { state, dispose } = setup()
    /** 首个请求只在新结果已展示后才拒绝。 */
    const pending = deferred<GitMergePreview>()
    /** 无唯一基点时明确保留 null，不用 HEAD 代替。 */
    const blocked = { ...conflict, base: null, outcome: 'blocked', reason: '无法确定唯一共同祖先' }
    vi.mocked(invoke).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(blocked)
    await state.inspect()
    /** 原生请求仍在运行，取消只影响展示。 */
    const first = state.checkMerge()
    state.dismissMerge()
    await state.checkMerge()
    pending.refuse('旧错误')
    await first
    expect(state.mergePanel.value).toEqual({ status: 'ready', result: blocked })
    state.close()
    expect(state.mergePanel.value).toBeNull()
    dispose()
  })

  it.each([
    { root: '另一工作树' }, { branch: 'topic' }, { upstream: 'origin/other' },
    { head: upstreamOid, target: localTip.oid }, { head: localTip.oid.slice(0, 8) }, { target: '4'.repeat(40) },
    { base: null }, { paths: [null] }, { outcome: 'unknown' }, { outcome: 'blocked', paths: ['旧路径'] },
  ])('拒绝范围或结构失配的预检回包 %o，双向比较仍可用', async mismatch => {
    mockDivergence()
    const { state, dispose } = setup()
    vi.mocked(invoke).mockResolvedValueOnce({ ...conflict, ...mismatch })
    await state.inspect()
    await state.checkMerge()
    expect(state.mergePanel.value?.status).toBe('error')
    state.dismissMerge()
    await state.switchSide('local')
    expect(state.commits.value[0]).toEqual(localTip)
    dispose()
  })

  it.each(['advance', 'push'] as const)('分叉从 %s 打开后原地换侧，锁定两份只读范围和各自的分页总数', async mode => {
    /** 保留所有写入的调用记录，验证交替浏览不能进入原预检的确认流程。 */
    const { state, fastForward, pushCurrent, publishBranch, dispose } = setup()
    /** 直接核对对象身份，避免在前端翻转对象后误用原方向的版本。 */
    const { local, upstream, upstreamTip } = mockDivergence()
    await state.inspect(false, mode)
    expect(state.side.value).toBe(mode === 'advance' ? 'upstream' : 'local')
    expect(state.comparison.value).toBe(mode === 'advance' ? upstream : local)
    expect(state.total.value).toBe(mode === 'advance' ? 1 : 2)
    await state.switchSide('local')
    expect(state.comparison.value).toBe(local)
    expect(state.commits.value).toEqual([localTip])
    expect(state.total.value).toBe(2)
    await state.more()
    expect(loadIncomingPage).toHaveBeenLastCalledWith('甲', local, 1, 60)
    expect(state.commits.value).toEqual([localTip, older])
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenLastCalledWith('甲', local, file)
    await state.commit.selectCommit(localTip, '二')
    await state.showFile(file)
    expect(loadCommitDiff).toHaveBeenLastCalledWith('甲', localTip.oid, '二', file)
    await state.switchSide('local')
    expect(state.commit.parent.value).toBe('二')
    await state.switchSide('upstream')
    expect(state.commit.selected.value).toBeNull()
    expect(state.commit.diff.value).toBeNull()
    expect(state.comparison.value).toBe(upstream)
    expect(state.commits.value).toEqual([upstreamTip])
    expect(loadIncomingPage).toHaveBeenLastCalledWith('甲', upstream, 0, 60)
    expect(loadIncomingFiles).toHaveBeenLastCalledWith('甲', upstream)
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenLastCalledWith('甲', upstream, file)
    expect(previewGitPush).toHaveBeenCalledTimes(mode === 'push' ? 1 : 0)
    expect(previewGitAdvance).toHaveBeenCalledTimes(mode === 'advance' ? 1 : 0)
    expect(state.outgoing.value).toBe(mode === 'push')
    state.review()
    expect(state.confirming.value).toBe(false)
    await state.confirm()
    expect(fastForward).not.toHaveBeenCalled()
    expect(pushCurrent).not.toHaveBeenCalled()
    expect(publishBranch).not.toHaveBeenCalled()
    dispose()
  })

  it('首次分页仍在等待时切到本地再切回，旧清单、翻页失败和提交详情均不能解除新一轮加载', async () => {
    /** 两次上游查询使用相同版本，必须靠每次换侧的序号识别迟到结果。 */
    const { state, dispose } = setup()
    /** 返回同一个预览对象，模拟两侧各自的原生分页请求。 */
    const { upstreamTip } = mockDivergence()
    /** 初次上游页与文件清单同时挂起，第二次上游读取也分别挂起。 */
    const oldPage = deferred<HistoryPage>()
    /** 上游第一次进入时发出的净变化查询。 */
    const oldFiles = deferred<HistoryFile[]>()
    /** 中途切入本地后发出的下一页。 */
    const more = deferred<HistoryPage>()
    /** 合并提交第二个父节点的详情。 */
    const detail = deferred<Awaited<ReturnType<typeof loadCommitDetail>>>()
    /** 回到上游时新发出的首页。 */
    const freshPage = deferred<HistoryPage>()
    /** 回到上游时新发出的文件清单。 */
    const freshFiles = deferred<HistoryFile[]>()
    vi.mocked(loadIncomingPage).mockReturnValueOnce(oldPage.promise)
    vi.mocked(loadIncomingFiles).mockReturnValueOnce(oldFiles.promise)
    /** 弹窗拿到端点后立即可切换，无需等待上游的第一次查询。 */
    const first = state.inspect()
    await nextTick()
    expect(state.paging.value && state.listing.value).toBe(true)
    await state.switchSide('local')
    vi.mocked(loadIncomingPage).mockReturnValueOnce(more.promise).mockReturnValueOnce(freshPage.promise)
    vi.mocked(loadIncomingFiles).mockReturnValueOnce(freshFiles.promise)
    vi.mocked(loadCommitDetail).mockReturnValueOnce(detail.promise)
    /** 正在追加本地第二页和查看详情时，再切回上游。 */
    const pendingPage = state.more()
    /** 在途提交详情与分页完成顺序相互独立。 */
    const pendingDetail = state.commit.selectCommit(localTip, '二')
    /** 最新的一轮必须独自持有加载状态。 */
    const latest = state.switchSide('upstream')
    oldPage.finish({ commits: [{ ...upstreamTip, subject: '过期的第一页' }], hasMore: false })
    oldFiles.refuse('上次文件查询失败')
    more.refuse('本地翻页失败')
    detail.finish({ oid: localTip.oid, parent: '二', parents: localTip.parents, message: '迟到详情', files: [file] })
    await Promise.all([first, pendingPage, pendingDetail])
    expect(state.paging.value && state.listing.value).toBe(true)
    expect(state.pageError.value || state.listError.value || state.problem.value).toBe('')
    expect(state.net.value).toBeNull()
    expect(state.commits.value).toEqual([])
    expect(state.commit.detail.value).toBeNull()
    freshPage.finish({ commits: [upstreamTip], hasMore: false })
    freshFiles.finish([file])
    await latest
    expect(state.commits.value).toEqual([upstreamTip])
    expect(state.files.value).toEqual([file])
    expect(state.paging.value || state.listing.value || state.checking.value).toBe(false)
    dispose()
  })

  it('同路径的整批和单次补丁交错返回，切回上游后不复用文件内容或错误', async () => {
    /** 同一对象也要重新查询，不能靠文件引用或路径判断补丁是否可复用。 */
    const { state, dispose } = setup()
    /** 两次整批查询使用的原生上游快照相同。 */
    const { upstream } = mockDivergence()
    /** 第一轮上游整批补丁晚于最新的上游补丁返回。 */
    const old = deferred<Awaited<ReturnType<typeof loadIncomingDiff>>>()
    /** 本地合并提交的补丁在切回上游后才报错。 */
    const single = deferred<Awaited<ReturnType<typeof loadCommitDiff>>>()
    vi.mocked(loadIncomingDiff).mockReturnValueOnce(old.promise)
    vi.mocked(loadCommitDiff).mockReturnValueOnce(single.promise)
    await state.inspect()
    /** 首次整批请求发出后立即换侧。 */
    const oldPatch = state.showFile(file)
    await state.switchSide('local')
    await state.commit.selectCommit(localTip, '二')
    /** 与上游文件同名的单次提交补丁。 */
    const singlePatch = state.showFile(file)
    await state.switchSide('upstream')
    await state.showFile(file)
    expect(loadIncomingDiff).toHaveBeenCalledTimes(2)
    expect(loadIncomingDiff).toHaveBeenLastCalledWith('甲', upstream, file)
    single.refuse('过期补丁错误')
    old.finish({ kind: 'patch', content: '过期上游补丁' })
    await Promise.all([oldPatch, singlePatch])
    expect(state.commit.diffError.value).toBe('')
    expect(state.commit.diff.value?.content).toBe('整批变化')
    expect(state.commit.parent.value).toBeNull()
    dispose()
  })

  it('无唯一基点的两侧都只查询单次提交，刷新失效后不能再切换旧快照', async () => {
    /** 模拟窗口重新激活，仓库与索引标识均未改变。 */
    const { state, revision, dispose } = setup()
    mockDivergence(null)
    await state.inspect(false, 'push')
    for (const side of ['local', 'upstream'] as const) {
      await state.switchSide(side)
      await state.listFiles()
      await state.showFile(file)
      expect(state.net.value).toBeNull()
      await state.commit.selectCommit(state.commits.value[0])
      await state.showFile(file)
      expect(state.commit.diff.value?.content).toBe('逐次变化')
    }
    expect(loadIncomingFiles).not.toHaveBeenCalled()
    expect(loadIncomingDiff).not.toHaveBeenCalled()
    expect(loadCommitDiff).toHaveBeenCalledTimes(2)
    revision.value++
    await state.switchSide('local')
    expect(state.preview.value).toBeNull()
    expect(state.problem.value).toContain('重新预览')
    expect(loadIncomingPage).toHaveBeenCalledTimes(2)
    dispose()
  })

  it('推送入口重读分叉保留上游侧，恢复单向领先后只按新快照展示和确认本地历史', async () => {
    /** 重新预览由工作台同步后再触发，不能在切换浏览侧时自动调用另一个预检。 */
    const { state, pushCurrent, fastForward, dispose } = setup()
    /** 两侧端点和版本由同一个原生响应提供。 */
    const { upstream } = mockDivergence()
    await state.inspect(false, 'push')
    await state.switchSide('upstream')
    await state.inspect(true)
    expect(state.comparison.value).toBe(upstream)
    expect(state.canConfirm.value).toBe(false)
    vi.mocked(previewGitPush).mockResolvedValueOnce({ ...outgoing, token: '新的单向令牌' })
    vi.mocked(loadIncomingPage).mockResolvedValueOnce({ commits: [localTip, older], hasMore: false })
    await state.inspect(true)
    await state.switchSide('upstream')
    expect(state.side.value).toBe('local')
    expect(state.comparison.value).toBe(outgoing.comparison)
    expect(state.confirming.value).toBe(false)
    expect(previewGitAdvance).not.toHaveBeenCalled()
    expect(previewGitPush).toHaveBeenCalledTimes(3)
    expect(pushCurrent).not.toHaveBeenCalled()
    state.review()
    await state.confirm()
    expect(pushCurrent).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ token: '新的单向令牌' }))
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it.each(['相同版本', '端点错误', '基点不同', '混入首次发布'] as const)('分叉反向范围出现%s时拒绝混用快照', async reason => {
    /** 不向任一方向发送拼装或跨预览的范围。 */
    const { state, dispose } = setup()
    /** 替换反向数据，预检时应当阻止不一致的端点进入弹窗。 */
    const { advance, local, upstream } = mockDivergence()
    /** 其余字段保留原值，每个用例只改变一个属性。 */
    const invalid = reason === '相同版本' ? { version: upstream.version } : reason === '端点错误' ? { head: local.target }
      : reason === '基点不同' ? { base: null } : { initial: true }
    vi.mocked(previewGitAdvance).mockResolvedValueOnce({ ...advance, reverse: { ...local, ...invalid } })
    await state.inspect()
    expect(state.problem.value).toContain('分叉比较')
    expect(state.canConfirm.value).toBe(false)
    expect(loadIncomingPage).not.toHaveBeenCalled()
    expect(loadIncomingFiles).not.toHaveBeenCalled()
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

  it.each([
    ['后端受阻', { blockedReason: '不允许普通推送' }], ['缺少令牌', { token: null }],
    ['缺少主机', { endpoint: '' }], ['本地上游', { remote: '.' }], ['非分支目标', { destination: 'refs/tags/v1' }],
    ['基点不符', { comparison: { ...outgoing.comparison, base: '其他' } }],
    ['提交缩写', { comparison: { ...outgoing.comparison, head: '1234', base: '1234' } }],
  ] as const)('推送预检存在%s时保持只读，单向领先也不能放行', async (_, invalid) => {
    /** 带有不完整目标或过期令牌的响应仍可浏览历史，但不能进入二次确认。 */
    const { state, pushCurrent, dispose } = setup()
    vi.mocked(previewGitPush).mockResolvedValueOnce({ ...outgoing, ...invalid })
    await state.inspect(false, 'push')
    expect(state.pushBlock.value).toBeTruthy()
    expect(state.canConfirm.value).toBe(false)
    state.review()
    await state.confirm()
    expect(pushCurrent).not.toHaveBeenCalled()
    dispose()
  })

  it('浏览器即便拿到完整预览也不能确认推送', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    /** 演示令牌和运行环境分别核验，伪造可写快照不能替代桌面能力。 */
    const { state, pushCurrent, dispose } = setup()
    await state.inspect(false, 'push')
    expect(state.pushBlock.value).toContain('桌面')
    state.review()
    await state.confirm()
    expect(pushCurrent).not.toHaveBeenCalled()
    dispose()
  })

  it('先查看单次提交才收到净变化时，先展示完整清单后再允许确认', async () => {
    /** 模拟本地提交先于整批文件清单到达。 */
    const waiting = deferred<HistoryFile[]>()
    /** 切换到提交详情后收到的文件清单尚未展示给用户。 */
    const { state, dispose } = setup()
    vi.mocked(loadIncomingFiles).mockReturnValueOnce(waiting.promise)
    /** 预览仍在读文件，但可以先查看已到达的提交。 */
    const pending = state.inspect(false, 'push')
    await nextTick()
    await nextTick()
    await state.commit.selectCommit(state.commits.value[0])
    waiting.finish([file])
    await pending
    expect(state.canPush.value).toBe(false)
    expect(state.pushBlock.value).toContain('全部变化')
    state.commit.clearCommit()
    await nextTick()
    expect(state.canPush.value).toBe(true)
    await state.commit.selectCommit(localTip)
    expect(state.canPush.value).toBe(true)
    dispose()
  })

  it('上一次预检等待中发生短暂读回，即使版本相同也不能覆盖重新打开的快进预览', async () => {
    /** 延迟推送预检，直到同一工作树打开另一个方向的比较。 */
    const waiting = deferred<PushPreview>()
    /** 读回还未更新标签版本，忙碌开始时就必须废弃旧请求。 */
    const { state, updating, dispose } = setup()
    vi.mocked(previewGitPush).mockReturnValueOnce(waiting.promise)
    /** 推送预检在另一次仓库同步前发出。 */
    const pending = state.inspect(false, 'push')
    updating.value = true
    updating.value = false
    expect(state.checking.value).toBe(false)
    expect(state.problem.value).toContain('重新预览')
    state.close()
    await state.inspect()
    waiting.finish(outgoing)
    await pending
    expect(state.outgoing.value).toBe(false)
    expect(state.canAdvance.value).toBe(true)
    expect(state.canPush.value).toBe(false)
    expect(loadIncomingPage).toHaveBeenCalledOnce()
    dispose()
  })

  it('净变化尚未读完、分页或补丁出错时禁止推送，空净变化仍可核对提交历史', async () => {
    /** 控制文件查询比提交查询晚返回，用于区分尚未加载和两端内容一致。 */
    const waiting = deferred<HistoryFile[]>()
    /** 同一份快照内重试读取，绝不自动执行写入。 */
    const { state, pushCurrent, dispose } = setup()
    vi.mocked(loadIncomingFiles).mockReturnValueOnce(waiting.promise)
    vi.mocked(loadIncomingPage).mockResolvedValueOnce({ commits: [localTip], hasMore: true })
      .mockRejectedValueOnce('下一页失败').mockResolvedValueOnce({ commits: [older], hasMore: false })
    /** 等预检和首批提交返回，净变化仍挂起。 */
    const pending = state.inspect(false, 'push')
    await nextTick()
    await nextTick()
    expect(state.listing.value).toBe(true)
    expect(state.canPush.value).toBe(false)
    waiting.refuse('净变化失败')
    await pending
    expect(state.canPush.value).toBe(false)
    await state.listFiles()
    expect(state.canPush.value).toBe(true)
    await state.more()
    expect(state.canPush.value).toBe(false)
    await state.more()
    vi.mocked(loadIncomingDiff).mockRejectedValueOnce('补丁未读完')
    await state.showFile(file)
    expect(state.canPush.value).toBe(false)
    await state.showFile(file)
    expect(state.canPush.value).toBe(true)
    vi.mocked(loadIncomingFiles).mockResolvedValueOnce([])
    await state.inspect(true)
    expect(state.net.value).toEqual([])
    expect(state.canPush.value).toBe(true)
    expect(pushCurrent).not.toHaveBeenCalled()
    dispose()
  })

  it.each(['刷新引用', '换索引', '修正路径', '切后台', '其他写入', '关闭弹窗'])('推送确认后%s，立即点击也不能写入', async change => {
    /** 操作发生在同一调用栈，不允许依赖下一次视图刷新才能拒绝旧确认。 */
    const { state, revision, repository, project, active, updating, pushCurrent, dispose } = setup()
    await state.inspect(false, 'push')
    state.review()
    expect(state.confirming.value).toBe(true)
    if (change === '刷新引用') ++revision.value
    if (change === '换索引') repository.value = { ...repo, writeToken: '另一个版本' }
    if (change === '修正路径') project.value.path = 'D:/新位置'
    if (change === '切后台') active.value = false
    if (change === '其他写入') updating.value = true
    if (change === '关闭弹窗') state.close()
    await state.confirm()
    expect(state.confirming.value).toBe(false)
    expect(state.preview.value).toBeNull()
    expect(pushCurrent).not.toHaveBeenCalled()
    dispose()
  })

  it('仅显式确认启动推送，双击和取消回执都不解锁，拒绝保留原文且下一次确认换用新的 UUID', async () => {
    /** 暂不结束真实写入的替身，即使已受理取消也保留工作台互斥。 */
    const job = deferred<void>()
    /** 当前标签临时失活后允许回到同一任务手动申请取消。 */
    const { state, pushCurrent, fastForward, active, dispose } = setup()
    pushCurrent.mockReturnValueOnce(job.promise)
    await state.inspect(false, 'push')
    await state.confirm()
    state.review()
    state.back()
    await state.confirm()
    expect(pushCurrent).not.toHaveBeenCalled()
    state.review()
    /** 在写入完成前模拟连续确认、收起、回到本项目与双击取消。 */
    const pending = state.confirm()
    await state.confirm()
    state.close()
    expect(state.opened.value).toBe(true)
    active.value = false
    expect(state.opened.value).toBe(false)
    expect(cancelGitPush).not.toHaveBeenCalled()
    active.value = true
    expect(state.opened.value).toBe(true)
    /** 对本次写入生成的标识必须与发送给取消命令的标识完全一致。 */
    const { operationId } = pushCurrent.mock.calls[0][0]
    expect(operationId).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i)
    expect(pushCurrent).toHaveBeenCalledExactlyOnceWith({ expected: repo.writeToken, token: outgoing.token, operationId })
    await Promise.all([state.cancelPush(), state.cancelPush()])
    expect(cancelGitPush).toHaveBeenCalledExactlyOnceWith('甲', operationId)
    expect(state.cancelling.value && state.applying.value).toBe(true)
    await state.inspect(true)
    await state.confirm()
    expect(previewGitPush).toHaveBeenCalledOnce()
    expect(pushCurrent).toHaveBeenCalledOnce()
    job.refuse('推送已中断，远端可能已更新。请先核对。')
    await pending
    expect(state.problem.value).toBe('推送已中断，远端可能已更新。请先核对。')
    expect(state.preview.value).toBeNull()
    await state.inspect(true)
    await state.confirm()
    expect(pushCurrent).toHaveBeenCalledOnce()
    state.review()
    await state.confirm()
    expect(pushCurrent.mock.calls[1][0].operationId).not.toBe(operationId)
    expect(state.opened.value).toBe(false)
    expect(fastForward).not.toHaveBeenCalled()
    dispose()
  })

  it('申请取消失败允许手动重发，切仓后的迟到回执和推送结果都不污染新预览', async () => {
    /** 原项目的推送和最后一次取消回执独立挂起。 */
    const task = deferred<void>()
    /** 先失败两次，随后等待已经切仓后才返回的原生回执。 */
    const receipt = deferred<boolean>()
    /** 新项目可在其他工作树打开自己的预览。 */
    const { state, pushCurrent, project, dispose } = setup()
    pushCurrent.mockReturnValueOnce(task.promise)
    vi.mocked(cancelGitPush).mockResolvedValueOnce(false).mockRejectedValueOnce('申请失败').mockReturnValueOnce(receipt.promise)
    await state.inspect(false, 'push')
    state.review()
    /** 旧任务最终返回的拒绝信息由原项目工作台处理。 */
    const pending = state.confirm()
    await state.cancelPush()
    expect(state.cancelProblem.value).toContain('稍后重试')
    await state.cancelPush()
    expect(state.cancelProblem.value).toContain('未能发送')
    expect(state.applying.value).toBe(true)
    /** 在旧请求返回前切换项目，防止它改写新请求的错误状态。 */
    const cancelling = state.cancelPush()
    project.value = { id: '乙', path: 'D:/乙' }
    await state.inspect(false, 'push')
    receipt.finish(false)
    task.refuse('原项目推送失败')
    await Promise.all([cancelling, pending])
    expect(state.problem.value || state.cancelProblem.value).toBe('')
    expect(state.canPush.value).toBe(true)
    expect(pushCurrent).toHaveBeenCalledOnce()
    expect(cancelGitPush).toHaveBeenCalledTimes(3)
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
