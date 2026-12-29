import { beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick, ref } from 'vue'
import {
  commitGitStaged, loadGitConflictDetail, loadGitDiff, loadGitRepository, setGitStaged,
  type GitChange, type GitConflictDetail, type GitDiff, type GitRepository,
} from '@/lib/git'
import { useGitWorkbench } from './useGitWorkbench'
import { linkGitUpstream } from '@/lib/gitLinkUpstream'
import { addGitRemote } from '@/lib/gitAddRemote'
import { switchGitBranch, type BranchRequest } from '@/lib/gitBranches'

// 这里控制桌面命令完成的顺序，复现切仓及连续选择文件时无法靠计时稳定复现的竞态。
vi.mock('@/lib/git', () => ({
  loadGitRepository: vi.fn(), loadGitDiff: vi.fn(), loadGitConflictDetail: vi.fn(), setGitStaged: vi.fn(), commitGitStaged: vi.fn(),
}))
vi.mock('@/lib/gitBranches', () => ({ switchGitBranch: vi.fn() }))
vi.mock('@/lib/gitLinkUpstream', () => ({ linkGitUpstream: vi.fn() }))
vi.mock('@/lib/gitAddRemote', () => ({ addGitRemote: vi.fn() }))

/** 一份文件同时有暂存和未暂存改动，二者必须通过层和路径一起区分。 */
const staged: GitChange = { path: 'src/入口.ts', originalPath: null, layer: 'staged', status: 'M' }
const unstaged: GitChange = { ...staged, layer: 'unstaged' }

/** 构造两个可区分的仓库快照。 */
function repository(name: string, changes: GitChange[] = [staged, unstaged]): GitRepository {
  return { root: name, branch: name, headState: 'branch', writeToken: 'snapshot-' + name, changes }
}

/** 将可控的完成或失败回调暴露给测试，替代不确定的定时等待。 */
function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (reason: Error) => void
  const promise = new Promise<T>((accept, fail) => { resolve = accept; reject = fail })
  return { promise, resolve, reject }
}

describe('未解决文件与普通差异共用一次选择', () => {
  /** 未解决记录保留工作区层，不需要在 GitChange 上添加阶段信息。 */
  const first: GitChange = { ...unstaged, path: '冲突/甲.txt', status: 'U' }
  /** 同一工作树中的另一冲突路径，用于检查迟到结果与最后一次选择的归属。 */
  const second: GitChange = { ...first, path: '冲突/乙.txt' }
  /** 同时保留部分暂存的普通文件，避免错误地锁定整个文件列表。 */
  const tree = repository('冲突工作树', [first, second, staged, unstaged])

  /** 内容由调用者标记，以区分同路径、同令牌下先后两次读回。 */
  function detail(change: GitChange, content = '组合差异'): GitConflictDetail {
    return {
      path: change.path, code: 'UU', stages: [], working: { kind: 'patch', content }, renames: [], renameNote: null,
    }
  }

  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(loadGitRepository).mockResolvedValue(tree)
    vi.mocked(loadGitDiff).mockResolvedValue({ kind: 'patch', content: '普通文件' })
  })

  it.each(['成功', '失败'])('冲突只查一次详情，切到普通文件后忽略迟到的%s结果', async outcome => {
    /** 未完成的详情可以晚于普通差异交付。 */
    const slow = deferred<GitConflictDetail>()
    vi.mocked(loadGitConflictDetail).mockReturnValueOnce(slow.promise)
    /** 用实际工作台执行点选和守卫，不访问任何项目目录。 */
    const view = useGitWorkbench()
    await view.open('甲')
    expect(loadGitConflictDetail).not.toHaveBeenCalled()
    /** 连点同一冲突路径只启动一次读取。 */
    const pending = view.select(first)
    await view.select(first)
    expect(view.diffLoading.value).toBe(true)
    expect(loadGitConflictDetail).toHaveBeenCalledExactlyOnceWith('甲', first.path, tree.writeToken)
    expect(loadGitDiff).not.toHaveBeenCalled()
    await view.select(unstaged)
    if (outcome === '成功') slow.resolve(detail(first))
    else slow.reject(new Error('迟到的错误'))
    await pending
    expect(view.conflict.value).toBeNull()
    expect(view.diffError.value).toBe('')
    expect(view.diff.value?.content).toBe('普通文件')
    expect(loadGitDiff).toHaveBeenCalledExactlyOnceWith('甲', unstaged, null)
    view.dispose()
  })

  it('普通差异和上一条冲突均不能提前结束新查询，错误路径必须拒收', async () => {
    /** 旧补丁、旧冲突和新冲突各有独立的完成次序。 */
    const patch = deferred<GitDiff>()
    /** 旧冲突返回时新文件还在读取。 */
    const earlier = deferred<GitConflictDetail>()
    /** 用当前请求返回错误路径，验证不能只依赖请求编号。 */
    const current = deferred<GitConflictDetail>()
    vi.mocked(loadGitDiff).mockReturnValueOnce(patch.promise)
    vi.mocked(loadGitConflictDetail).mockReturnValueOnce(earlier.promise).mockReturnValueOnce(current.promise)
    /** 只选最后一条记录。 */
    const view = useGitWorkbench()
    await view.open('甲')
    /** 依次发起三次点选，先不等待任何一个请求。 */
    const old = [view.select(staged), view.select(first)]
    /** 末次查询必须独占加载和错误状态。 */
    const pending = view.select(second)
    earlier.resolve(detail(first))
    patch.resolve({ kind: 'patch', content: '旧补丁' })
    await Promise.all(old)
    expect(view.diffLoading.value).toBe(true)
    expect(view.diff.value).toBeNull()
    expect(view.conflict.value).toBeNull()
    current.resolve(detail(first))
    await pending
    expect(view.diffError.value).toContain('刷新')
    expect(view.conflict.value).toBeNull()
    expect(view.diffLoading.value).toBe(false)
    view.dispose()
  })

  it('后台读回立刻清空冲突，排队期间只将最后选择交给最终仓库版本', async () => {
    /** 第一轮读回仍显示旧版本，收到新激活事件后必须跳过它。 */
    const intermediate = deferred<GitRepository>()
    /** 最后一轮重新创建记录，防止沿用旧对象。 */
    const latest = { ...tree, writeToken: '最新版本', changes: tree.changes.map(item => ({ ...item })) }
    vi.mocked(loadGitRepository).mockResolvedValueOnce(tree).mockReturnValueOnce(intermediate.promise).mockResolvedValueOnce(latest)
    vi.mocked(loadGitConflictDetail).mockResolvedValueOnce(detail(first)).mockResolvedValueOnce(detail(second, '新版本'))
    /** 后台同步保留列表，可以继续切换点选。 */
    const view = useGitWorkbench()
    await view.open('甲')
    await view.select(first)
    expect(view.conflict.value?.path).toBe(first.path)
    /** 连续激活应共用同一轮队列，期间不向旧仓库查询文件。 */
    const pending = [view.synchronize(), view.synchronize(), view.synchronize()]
    expect(view.conflict.value).toBeNull()
    await view.select(staged)
    await view.select(second)
    expect(loadGitConflictDetail).toHaveBeenCalledOnce()
    expect(loadGitDiff).not.toHaveBeenCalled()
    intermediate.resolve(tree)
    await Promise.all(pending)
    expect(loadGitConflictDetail).toHaveBeenCalledTimes(2)
    expect(loadGitConflictDetail).toHaveBeenLastCalledWith('甲', second.path, '最新版本')
    expect(view.selected.value).toBe(view.repository.value?.changes[1])
    expect(view.conflict.value?.working.content).toBe('新版本')
    await view.select(first)
    expect(loadGitConflictDetail).toHaveBeenCalledTimes(2)
    expect(view.conflict.value?.path).toBe(second.path)
    view.dispose()
  })

  it.each(['仍有普通修改', '已移除'])('外部解决后%s，旧响应在后台读回期间和之后都不能恢复预览', async result => {
    /** 冲突仍在查询时焦点恢复。 */
    const slow = deferred<GitConflictDetail>()
    /** 外部变更的改动列表暂时尚未返回。 */
    const reload = deferred<GitRepository>()
    vi.mocked(loadGitConflictDetail).mockReturnValueOnce(slow.promise)
    vi.mocked(loadGitRepository).mockResolvedValueOnce(tree).mockReturnValueOnce(reload.promise)
    /** 模拟从编辑器回到工作台，原路径或已消失，或仍有同层修改。 */
    const view = useGitWorkbench()
    await view.open('甲')
    /** 即使详情先于新列表到达，也不能短暂显示。 */
    const pending = view.select(first)
    /** 外部解决后的快照只保留普通修改或空列表。 */
    const sync = view.synchronize()
    slow.resolve(detail(first))
    await pending
    expect(view.conflict.value).toBeNull()
    reload.resolve({ ...tree, changes: result === '已移除' ? [] : [{ ...first, status: 'M' }] })
    await sync
    expect(view.selected.value).toBeNull()
    expect(view.conflicted.value).toBe(false)
    expect(view.conflict.value).toBeNull()
    expect(view.diffLoading.value).toBe(false)
    expect(loadGitDiff).not.toHaveBeenCalled()
    expect(loadGitConflictDetail).toHaveBeenCalledOnce()
    view.dispose()
  })

  it('失败后通过同步队列使用新令牌重试，同令牌下手动刷新工作区也必须重新读取', async () => {
    /** 令牌可能只反映索引，不能用作工作区文本缓存键。 */
    const updated = { ...tree, writeToken: '新版本' }
    vi.mocked(loadGitRepository).mockResolvedValueOnce(tree).mockResolvedValue(updated)
    vi.mocked(loadGitConflictDetail).mockRejectedValueOnce(new Error('冲突已变化，请刷新'))
      .mockResolvedValueOnce(detail(first, '重试')).mockResolvedValueOnce(detail(first, '外部编辑'))
    /** 普通文件预览、冲突详情和错误互斥。 */
    const view = useGitWorkbench()
    await view.open('甲')
    await view.select(staged)
    await view.select(first)
    expect(view.diff.value).toBeNull()
    expect(view.diffError.value).toBe('冲突已变化，请刷新')
    await view.synchronize()
    expect(loadGitConflictDetail).toHaveBeenLastCalledWith('甲', first.path, '新版本')
    expect(view.diffError.value).toBe('')
    expect(view.conflict.value?.working.content).toBe('重试')
    await view.open('甲')
    expect(view.conflict.value?.working.content).toBe('外部编辑')
    expect(loadGitConflictDetail).toHaveBeenCalledTimes(3)
    await view.select(unstaged)
    expect(view.conflict.value).toBeNull()
    view.dispose()
  })

  it('再次进入已读详情不重复查询，手动刷新发现项目所属工作树改变后不续查同名路径', async () => {
    /** 子目录在外部成为独立仓库，仍有恰好同名的未解决路径。 */
    const nested = { ...tree, root: '独立子目录', changes: [{ ...first }] }
    vi.mocked(loadGitRepository).mockResolvedValueOnce(tree).mockResolvedValueOnce(nested)
    vi.mocked(loadGitConflictDetail).mockResolvedValue(detail(first))
    /** 项目 ID 和记录路径均未变化，只靠工作树根识别切仓。 */
    const view = useGitWorkbench()
    await view.open('甲', '记录路径')
    await view.select(first)
    await view.select(first)
    expect(view.conflict.value?.path).toBe(first.path)
    await view.open('甲', '记录路径')
    expect(view.repository.value?.root).toBe(nested.root)
    expect(view.selected.value).toBeNull()
    expect(view.conflict.value).toBeNull()
    expect(loadGitConflictDetail).toHaveBeenCalledOnce()
    view.dispose()
  })

  it.each(['切仓', '卸载', '隐藏'])('%s时旧冲突失效，即使仓库、路径和令牌相同也不接收', async action => {
    /** 标签隐藏但没有卸载的场景同样需要撤下冲突。 */
    const visible = ref(true)
    /** 延后原项目详情返回。 */
    const slow = deferred<GitConflictDetail>()
    vi.mocked(loadGitConflictDetail).mockReturnValueOnce(slow.promise).mockResolvedValueOnce(detail(first, '已重读'))
    /** 新项目可以碰巧与旧项目共用一棵工作树。 */
    const view = useGitWorkbench(() => visible.value)
    await view.open('甲')
    /** 旧查询最后才完成。 */
    const pending = view.select(first)
    if (action === '切仓') await view.open('乙')
    else if (action === '卸载') view.dispose()
    else { visible.value = false; await nextTick() }
    slow.resolve(detail(first))
    await pending
    expect(view.diffLoading.value).toBe(false)
    expect(view.conflict.value).toBeNull()
    if (action === '隐藏') {
      visible.value = true
      await vi.waitFor(() => expect(view.conflict.value?.working.content).toBe('已重读'))
    }
    view.dispose()
  })
})

describe('Git 工作台的异步选择', () => {
  beforeEach(() => { vi.resetAllMocks() })

  it('旧的上游确认、空目标和非前台操作都不能写入，原项目迟到警告不污染新项目', async () => {
    /** 旧分支与新分支由两个不同的项目标签表示。 */
    const active = ref(true)
    /** 项目标识随工作台打开切换，提交请求只在当前项目中生效。 */
    const view = useGitWorkbench(() => active.value)
    vi.mocked(loadGitRepository).mockImplementation(async id => repository(id))
    await view.open('关联甲')
    /** 后台停留时的旧确认不能在另一个标签执行。 */
    const request = { expected: 'snapshot-关联甲', remote: 'origin', remoteBranch: 'main', token: 'token' }
    for (const change of [{ remote: '.' }, { remoteBranch: '' }, { expected: 'stale' }, { token: ' ' }]) {
      await expect(view.linkUpstream({ ...request, ...change })).rejects.toThrow()
    }
    active.value = false
    await expect(view.linkUpstream(request)).rejects.toThrow()
    expect(linkGitUpstream).not.toHaveBeenCalled()
    active.value = true
    /** 直到切换项目后才收到原项目的配置核对提示。 */
    const slow = deferred<string | null>()
    vi.mocked(linkGitUpstream).mockReturnValueOnce(slow.promise)
    /** 工作台先获得互斥，再异步转交关联请求。 */
    const pending = view.linkUpstream(request)
    await expect(view.linkUpstream(request)).rejects.toThrow('正在更新')
    await view.open('关联乙')
    slow.resolve('已写入，请核对设置。')
    await expect(pending).rejects.toThrow('原项目核对关联上游')
    expect(linkGitUpstream).toHaveBeenCalledTimes(1)
    expect(linkGitUpstream).toHaveBeenCalledWith('关联甲', request)
    expect(view.feedback.value).toBeNull()
    await view.open('关联甲')
    expect(view.feedback.value).toEqual({ text: '已写入，请核对设置。', warning: true, error: false })
    view.dispose()
  })

  it('添加远端需要前台有效快照，切仓后忙碌或迟到的反馈不进入其他项目', async () => {
    /** 在同一工作台中先后查看两个项目。 */
    const active = ref(true)
    /** 工作台始终只能向发起预览时正在查看的项目保存。 */
    const view = useGitWorkbench(() => active.value)
    vi.mocked(loadGitRepository).mockImplementation(async id => repository(id))
    await view.open('原项目')
    /** 所有缺失或过期信息都应在调用原生桥接前被拦截。 */
    const request = { expected: 'snapshot-原项目', address: 'https://example.invalid/repo', remote: 'backup', token: '确认版本' }
    for (const change of [{ remote: '' }, { address: ' ' }, { expected: '旧' }, { token: '' }]) {
      await expect(view.addRemote({ ...request, ...change })).rejects.toThrow()
    }
    active.value = false
    await expect(view.addRemote(request)).rejects.toThrow()
    expect(addGitRemote).not.toHaveBeenCalled()
    active.value = true
    /** 延迟到另一项目已加载后才返回提示。 */
    const slow = deferred<string | null>()
    vi.mocked(addGitRemote).mockReturnValueOnce(slow.promise)
    /** 同一工作树的第二次写入不能复用预览。 */
    const pending = view.addRemote(request)
    await expect(view.addRemote(request)).rejects.toThrow('正在更新')
    await view.open('其他项目')
    slow.resolve('请刷新核对添加结果。')
    await expect(pending).rejects.toThrow('原项目核对添加远端')
    expect(addGitRemote).toHaveBeenCalledExactlyOnceWith('原项目', request)
    expect(view.feedback.value).toBeNull()
    await view.open('原项目')
    expect(view.feedback.value).toMatchObject({ text: '请刷新核对添加结果。', warning: true, error: false })
    view.dispose()
  })

  it.each(['成功', '失败'])('快速切仓时忽略旧仓库迟到的%s结果', async outcome => {
    const slow = deferred<GitRepository>()
    vi.mocked(loadGitRepository).mockReturnValueOnce(slow.promise).mockResolvedValueOnce(repository('B'))
    const view = useGitWorkbench()
    const first = view.open('A')
    await view.open('B')
    if (outcome === '成功') slow.resolve(repository('A'))
    else slow.reject(new Error('A 读取失败'))
    await first

    expect(view.repository.value?.branch).toBe('B')
    expect(view.repositoryError.value).toBe('')
    expect(view.repositoryLoading.value).toBe(false)
    expect(loadGitDiff).not.toHaveBeenCalled()
  })

  it('选同一文件的不同改动层时，迟到的暂存区差异不能覆盖工作区', async () => {
    const slow = deferred<GitDiff>()
    vi.mocked(loadGitRepository).mockResolvedValue(repository('A'))
    vi.mocked(loadGitDiff).mockReturnValueOnce(slow.promise).mockResolvedValueOnce({ kind: 'patch', content: '+工作区' })
    const view = useGitWorkbench()
    await view.open('A')
    const first = view.select(staged)
    await view.select(unstaged)
    slow.resolve({ kind: 'patch', content: '+暂存区' })
    await first

    expect(vi.mocked(loadGitDiff).mock.calls).toEqual([['A', staged, 'snapshot-A'], ['A', unstaged, null]])
    expect(view.selected.value?.layer).toBe('unstaged')
    expect(view.diff.value?.content).toBe('+工作区')
  })

  it('切换仓库后同名文件不会恢复旧选择，原文件的迟到错误不会弹到新仓库', async () => {
    const slow = deferred<GitDiff>()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('A')).mockResolvedValueOnce(repository('B'))
    vi.mocked(loadGitDiff).mockReturnValueOnce(slow.promise)
    const view = useGitWorkbench()
    await view.open('A')
    const first = view.select(staged)
    await view.open('B')
    slow.reject(new Error('旧文件已删除'))
    await first

    expect(view.selected.value).toBeNull()
    expect(view.diff.value).toBeNull()
    expect(view.diffError.value).toBe('')
    expect(view.diffLoading.value).toBe(false)
    expect(loadGitDiff).toHaveBeenCalledTimes(1)
  })

  it('外部改动使暂存预览失效时清空旧补丁，刷新后使用最新令牌重读', async () => {
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('old')).mockResolvedValueOnce(repository('new'))
    vi.mocked(loadGitDiff)
      .mockResolvedValueOnce({ kind: 'patch', content: '+旧' })
      .mockRejectedValueOnce('暂存内容已变化，请刷新改动列表')
      .mockResolvedValueOnce({ kind: 'patch', content: '+新' })
    await view.open('A')
    await view.select(staged)
    await view.select(staged)
    expect(view.diff.value).toBeNull()
    expect(view.diffError.value).toContain('请刷新')
    await view.open('A')
    expect(loadGitDiff).toHaveBeenLastCalledWith('A', staged, 'snapshot-new')
    expect(view.diff.value?.content).toBe('+新')
    expect(view.diffError.value).toBe('')
  })

  it('手动刷新只恢复仍然存在的同层文件，状态一致但内容变化时重新加载差异', async () => {
    vi.mocked(loadGitRepository)
      .mockResolvedValueOnce(repository('A')).mockResolvedValueOnce(repository('A'))
      .mockResolvedValueOnce(repository('A', [unstaged]))
    vi.mocked(loadGitDiff)
      .mockResolvedValueOnce({ kind: 'patch', content: '+旧' })
      .mockResolvedValueOnce({ kind: 'patch', content: '+新' })
    const view = useGitWorkbench()
    await view.open('A')
    await view.select(staged)
    await view.open('A')
    expect(view.diff.value?.content).toBe('+新')
    await view.open('A')
    expect(view.selected.value).toBeNull()
    expect(view.diff.value).toBeNull()
    expect(loadGitDiff).toHaveBeenCalledTimes(2)
  })

  it('刷新尚未返回时离开页面，不继续加载此前选中的文件', async () => {
    const slow = deferred<GitRepository>()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('A')).mockReturnValueOnce(slow.promise)
    vi.mocked(loadGitDiff).mockResolvedValueOnce({ kind: 'patch', content: '+旧' })
    const view = useGitWorkbench()
    await view.open('A')
    await view.select(staged)
    const refresh = view.open('A')
    view.dispose()
    slow.resolve(repository('A'))
    await refresh
    expect(loadGitDiff).toHaveBeenCalledTimes(1)
  })
})

describe('按文件暂存与本地提交', () => {
  it('身份未核实或版本变化时不丢失任何提交内容，用户再次确认才采用新版本', async () => {
    vi.mocked(loadGitRepository).mockResolvedValue(repository('署名'))
    vi.mocked(commitGitStaged).mockRejectedValueOnce('提交身份已变化').mockResolvedValueOnce(null)
    const view = useGitWorkbench()
    await view.open('署名')
    view.message.value = '保留此草稿'
    await view.commit('')
    expect(commitGitStaged).not.toHaveBeenCalled()
    await view.commit('旧姓名')
    expect(view.message.value).toBe('保留此草稿')
    expect(view.stagedCount.value).toBe(1)
    expect(view.feedback.value?.text).toContain('身份')
    await view.commit('新姓名')
    expect(commitGitStaged).toHaveBeenLastCalledWith('署名', 'snapshot-署名', '保留此草稿', '新姓名')
    expect(view.message.value).toBe('')
  })

  beforeEach(() => { vi.resetAllMocks() })

  it('同一文件的两层独立，连续暂存只发一次，读回后继续查看移动到暂存区的文件', async () => {
    const job = deferred<void>()
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('two-layers'))
      .mockResolvedValueOnce(repository('two-layers-new', [staged]))
    vi.mocked(loadGitDiff).mockResolvedValue({ kind: 'patch', content: '内容' })
    vi.mocked(setGitStaged).mockReturnValue(job.promise)
    await view.open('two-layers')
    await view.select(unstaged)
    const first = view.toggleStaged(unstaged)
    await view.toggleStaged(unstaged)
    expect(setGitStaged).toHaveBeenCalledTimes(1)
    expect(setGitStaged).toHaveBeenCalledWith('two-layers', unstaged, 'snapshot-two-layers')
    expect(view.writing.value).toBe('stage')
    job.resolve()
    await first
    expect(view.selected.value).toEqual(staged)
    expect(view.repository.value?.writeToken).toBe('snapshot-two-layers-new')
    expect(view.historyRevision.value).toBe(0)
    expect(view.writing.value).toBeNull()
  })

  it('将已暂存重命名的旧路径与新路径一起发送，并保留提交草稿', async () => {
    const renamed: GitChange = { path: '新文件', originalPath: '旧文件', status: 'R', layer: 'staged' }
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('rename', [renamed])).mockResolvedValueOnce(repository('rename', []))
    await view.open('rename')
    view.message.value = '重命名说明'
    await view.toggleStaged(renamed)
    expect(setGitStaged).toHaveBeenCalledWith('rename', renamed, 'snapshot-rename')
    expect(view.feedback.value).toEqual({ text: '已取消暂存：新文件', error: false })
    expect(view.message.value).toBe('重命名说明')
  })

  it('仅提交已展示的快照和说明，不隐式暂存另一层；提交成功后清空草稿并使历史失效', async () => {
    const job = deferred<string | null>()
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('commit')).mockResolvedValueOnce(repository('commit-new', [unstaged]))
    vi.mocked(commitGitStaged).mockReturnValueOnce(job.promise)
    await view.open('commit')
    view.message.value = '更新功能\n\n补充说明'
    const first = view.commit('身份版本')
    await view.commit('身份版本')
    expect(commitGitStaged).toHaveBeenCalledTimes(1)
    expect(commitGitStaged).toHaveBeenCalledWith('commit', 'snapshot-commit', '更新功能\n\n补充说明', '身份版本')
    expect(setGitStaged).not.toHaveBeenCalled()
    job.resolve(null)
    await first
    expect(view.repository.value?.changes).toEqual([unstaged])
    expect(view.message.value).toBe('')
    expect(view.historyRevision.value).toBe(1)
  })

  it('提交被拒后读回外部变化并保留说明，新的点击才使用新的快照', async () => {
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('stale')).mockResolvedValueOnce(repository('changed'))
      .mockResolvedValueOnce(repository('committed', []))
    vi.mocked(commitGitStaged).mockRejectedValueOnce('暂存区已变化').mockResolvedValueOnce(null)
    await view.open('stale')
    view.message.value = '保留这份说明'
    await view.commit('身份版本')
    expect(view.feedback.value).toEqual({ text: '暂存区已变化', error: true })
    expect(view.message.value).toBe('保留这份说明')
    expect(commitGitStaged).toHaveBeenCalledTimes(1)
    await view.commit('身份版本')
    expect(commitGitStaged).toHaveBeenLastCalledWith('stale', 'snapshot-changed', '保留这份说明', '身份版本')
  })

  it('离开写入中的仓库后，旧结果不会清除另一仓的说明，重返同一仓时等候已发出的操作', async () => {
    const job = deferred<string | null>()
    const first = useGitWorkbench()
    vi.mocked(loadGitRepository).mockImplementation(async id => repository(id))
    vi.mocked(commitGitStaged).mockReturnValueOnce(job.promise)
    await first.open('old', 'D:/old')
    first.message.value = '旧仓提交'
    const pending = first.commit('身份版本')
    first.dispose()
    const second = useGitWorkbench()
    const waiting = second.open('old', 'D:/old')
    expect(loadGitRepository).toHaveBeenCalledTimes(1)
    await second.open('new', 'D:/new')
    second.message.value = '新仓草稿'
    job.resolve(null)
    await Promise.all([waiting, pending])
    expect(second.repository.value?.branch).toBe('new')
    expect(second.message.value).toBe('新仓草稿')
    expect(second.feedback.value).toBeNull()
    await second.open('old', 'D:/old')
    expect(second.message.value).toBe('')
    await second.open('new', 'D:/new')
    expect(second.message.value).toBe('新仓草稿')
    await second.open('new', 'D:/另一个目录')
    expect(second.message.value).toBe('')
  })

  it('提交完成但读回失败时，保留成功反馈、清空草稿且不能基于旧快照再次写入', async () => {
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('refresh-failed')).mockRejectedValueOnce('目录已移动')
    vi.mocked(commitGitStaged).mockResolvedValueOnce(null)
    await view.open('refresh-failed')
    view.message.value = '已落盘'
    await view.commit('身份版本')
    expect(view.feedback.value).toEqual({ text: '已创建本地提交。', error: false })
    expect(view.repositoryError.value).toBe('目录已移动')
    expect(view.repository.value).toBeNull()
    expect(view.message.value).toBe('')
    await view.commit('身份版本')
    expect(commitGitStaged).toHaveBeenCalledTimes(1)
  })

  it.each([
    { timing: '重返前', warning: false },
    { timing: '重返前', warning: true },
    { timing: '重返后', warning: false },
    { timing: '重返后', warning: true },
  ])('离开项目后只向原目录显示一次写入结果（$timing、恢复提示 $warning）', async ({ timing, warning }) => {
    const job = deferred<string | null>()
    const original = useGitWorkbench()
    const draft = '等待钩子执行'
    const repoId = 'detached-feedback'
    const originalPath = 'D:/原始仓库'
    const text = warning ? '提交已生成。恢复索引位于 index.recovery。' : '钩子拒绝提交'
    vi.mocked(loadGitRepository).mockImplementation(async id => repository(id))
    vi.mocked(commitGitStaged).mockReturnValueOnce(job.promise)
    await original.open(repoId, originalPath)
    original.message.value = draft
    const pending = original.commit('身份版本')
    original.dispose()

    const next = useGitWorkbench()
    await next.open(repoId, 'D:/其他目录')
    const reopening = timing === '重返后' ? next.open(repoId, originalPath) : null
    if (warning) job.resolve(text)
    else job.reject(new Error(text))
    await pending
    if (reopening) await reopening
    else {
      expect(next.feedback.value).toBeNull()
      await next.open(repoId, originalPath)
    }
    expect(next.feedback.value).toEqual({ text: warning ? text : 'Error: ' + text, error: true })
    expect(next.message.value).toBe(warning ? '' : draft)
    await next.open('another-project', originalPath)
    expect(next.feedback.value).toBeNull()
    await next.open(repoId, originalPath)
    expect(next.feedback.value).toBeNull()
  })

  it('提交已创建但索引需恢复时提示恢复信息，即使读回仍有暂存文件也不沿用原说明', async () => {
    const view = useGitWorkbench()
    const warning = '提交已创建，但暂存区安装失败。已保留恢复索引。'
    vi.mocked(loadGitRepository).mockResolvedValue(repository('recover-index', [staged]))
    vi.mocked(commitGitStaged).mockResolvedValueOnce(warning)
    await view.open('recover-index')
    view.message.value = '已提交的说明'
    await view.commit('身份版本')
    expect(view.feedback.value).toEqual({ text: warning, error: true })
    expect(view.message.value).toBe('')
    expect(view.stagedCount.value).toBe(1)
    expect(view.historyRevision.value).toBe(1)
    await view.commit('身份版本')
    expect(commitGitStaged).toHaveBeenCalledTimes(1)
  })

  it('无暂存文件、空说明或有冲突时不发起普通提交；有冲突时仍能暂存其他文件', async () => {
    const conflict: GitChange = { ...unstaged, status: 'U', path: '冲突文件' }
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('guards', [unstaged]))
      .mockResolvedValueOnce(repository('guards')).mockResolvedValue(repository('guards', [conflict, unstaged, staged]))
    await view.open('guards')
    view.message.value = '草稿'
    await view.commit('身份版本')
    await view.open('guards')
    view.message.value = '  \n '
    await view.commit('身份版本')
    await view.open('guards')
    view.message.value = '草稿'
    await view.commit('身份版本')
    await view.toggleStaged(conflict)
    expect(commitGitStaged).not.toHaveBeenCalled()
    expect(setGitStaged).not.toHaveBeenCalled()
    await view.toggleStaged(unstaged)
    expect(setGitStaged).toHaveBeenCalledTimes(1)
  })
})

describe('分支面板交给工作台统一写入', () => {
  /** 快照和目标标识分别绑定当前工作树与列表里看到的分支提交。 */
  const request: BranchRequest = { name: 'feature/ui', create: false, targetOid: '1'.repeat(40), expected: 'snapshot-branch' }
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('branch')).mockResolvedValue({
      ...repository('branch'), branch: request.name, writeToken: 'switched',
    })
  })

  it('切换期间阻止重复写入，读回实际分支并保留独立草稿与文件层', async () => {
    const pending = deferred<string | null>()
    vi.mocked(switchGitBranch).mockReturnValueOnce(pending.promise)
    vi.mocked(loadGitDiff).mockResolvedValue({ kind: 'patch', content: '+文件' })
    const view = useGitWorkbench()
    await view.open('switch')
    await view.select(staged)
    view.message.value = '待核对的提交'
    const change = view.switchBranch(request)
    expect(view.writing.value).toBe('branch')
    expect(await view.switchBranch(request)).toBe(false)
    await view.toggleStaged(staged)
    await view.commit('身份版本')
    expect(setGitStaged).not.toHaveBeenCalled()
    expect(commitGitStaged).not.toHaveBeenCalled()
    pending.resolve(null)
    expect(await change).toBe(true)
    expect(switchGitBranch).toHaveBeenCalledExactlyOnceWith('switch', request)
    expect(view.repository.value?.branch).toBe(request.name)
    expect(view.feedback.value?.text).toContain(request.name)
    expect(view.message.value).toBe('待核对的提交')
    expect(view.selected.value?.layer).toBe('staged')
    expect(loadGitDiff).toHaveBeenLastCalledWith('switch', staged, 'switched')
    expect(view.historyRevision.value).toBe(1)
    expect(await view.switchBranch(request)).toBe(false)
    expect(switchGitBranch).toHaveBeenCalledTimes(1)
  })

  it('拒绝隐藏标签和过期请求，原生拒绝切换后保留反馈并读回外部变化', async () => {
    let visible = false
    const view = useGitWorkbench(() => visible)
    await view.open('stale-branch')
    expect(await view.switchBranch(request)).toBe(false)
    visible = true
    expect(await view.switchBranch({ ...request, expected: 'expired' })).toBe(false)
    expect(switchGitBranch).not.toHaveBeenCalled()
    vi.mocked(switchGitBranch).mockRejectedValueOnce('目标分支已移动')
    view.message.value = '保留说明'
    expect(await view.switchBranch(request)).toBe(false)
    expect(view.feedback.value).toEqual({ text: '目标分支已移动', error: true })
    expect(view.repository.value?.writeToken).toBe('switched')
    expect(view.message.value).toBe('保留说明')
    expect(view.historyRevision.value).toBe(1)
    view.dispose()
  })

  it('新建分支后即使钩子报错也按实际 HEAD 更新，保留警告且不重试', async () => {
    const view = useGitWorkbench()
    await view.open('hook-warning')
    const create = { ...request, create: true, targetOid: null }
    vi.mocked(switchGitBranch).mockResolvedValueOnce('分支已创建，post-checkout 钩子返回异常')
    await view.switchBranch(create)
    expect(switchGitBranch).toHaveBeenCalledExactlyOnceWith('hook-warning', create)
    expect(view.feedback.value?.text).toContain('post-checkout')
    expect(view.repository.value?.branch).toBe(request.name)
    expect(view.writing.value).toBeNull()
  })
})

describe('标签再次显示与同一工作树同步', () => {
  beforeEach(() => { vi.resetAllMocks() })

  it('复用版本未变的暂存补丁，工作区与手动刷新始终重读，标签摘要不发额外仓库请求', async () => {
    vi.mocked(loadGitRepository).mockResolvedValue(repository('缓存'))
    vi.mocked(loadGitDiff).mockResolvedValue({ kind: 'patch', content: '补丁' })
    const publish = vi.fn()
    const view = useGitWorkbench(undefined, publish)
    await view.open('缓存')
    await view.select(staged)
    await view.synchronize()
    expect(view.diff.value?.content).toBe('补丁')
    expect(view.selected.value).toBe(view.repository.value?.changes[0])
    expect(loadGitDiff).toHaveBeenCalledTimes(1)
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
    expect(publish).toHaveBeenLastCalledWith(expect.objectContaining({ branch: '缓存', changed: 1 }))
    await view.open('缓存')
    expect(loadGitDiff).toHaveBeenCalledTimes(2)
    await view.select(unstaged)
    await view.synchronize()
    expect(loadGitDiff).toHaveBeenCalledTimes(4)
    vi.mocked(loadGitRepository).mockRejectedValueOnce(new Error('失效'))
    await view.synchronize()
    expect(publish).toHaveBeenLastCalledWith(null)
  })

  it.each(['慢查询', '临时错误'])('激活事件密集到达时将%s后的请求合并，只发布最终状态和一次历史更新', async outcome => {
    const slow = deferred<GitRepository>()
    const final = deferred<GitRepository>()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('active'))
      .mockReturnValueOnce(slow.promise).mockReturnValueOnce(final.promise)
    vi.mocked(loadGitDiff).mockResolvedValue({ kind: 'patch', content: '补丁' })
    const view = useGitWorkbench()
    await view.open('active')
    await view.select(staged)
    const requests = Array.from({ length: 8 }, () => view.synchronize())
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
    if (outcome === '慢查询') slow.resolve(repository('过期结果'))
    else slow.reject(new Error('正在更新索引'))
    await nextTick()
    expect(loadGitRepository).toHaveBeenCalledTimes(3)
    expect(view.repository.value?.branch).toBe('active')
    expect(view.repositoryLoading.value).toBe(true)
    expect(view.repositoryError.value).toBe('')
    final.resolve({ ...repository('active'), branch: '新分支', writeToken: '新令牌' })
    await Promise.all(requests)
    expect(view.repository.value?.branch).toBe('新分支')
    expect(view.repositoryLoading.value).toBe(false)
    expect(view.historyRevision.value).toBe(1)
    expect(loadGitDiff).toHaveBeenCalledTimes(2)
    expect(loadGitDiff).toHaveBeenLastCalledWith('active', staged, '新令牌')
  })

  it('换项目时取消前一轮的补读，旧状态不会挤占当前仓库的查询', async () => {
    const slow = deferred<GitRepository>()
    vi.mocked(loadGitRepository).mockReturnValueOnce(slow.promise).mockResolvedValueOnce(repository('second'))
    const view = useGitWorkbench()
    const first = view.open('first')
    const active = view.synchronize()
    await view.open('second')
    slow.resolve(repository('first'))
    await Promise.all([first, active])
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
    expect(view.repository.value?.branch).toBe('second')
    expect(view.historyRevision.value).toBe(0)
  })

  it('回到标签后刷新分支与选中补丁，保留草稿，读回前阻止基于旧界面的写入', async () => {
    const active = ref(false)
    const pending = deferred<GitRepository>()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('tree')).mockReturnValueOnce(pending.promise)
    vi.mocked(loadGitDiff).mockResolvedValueOnce({ kind: 'patch', content: '旧' }).mockResolvedValueOnce({ kind: 'patch', content: '新' })
    const view = useGitWorkbench(() => active.value)
    await view.open('root')
    view.message.value = '属于根目录'
    await view.select(staged)
    active.value = true
    await nextTick()
    expect(view.repositoryLoading.value).toBe(true)
    expect(view.repository.value?.branch).toBe('tree')
    await view.commit('身份版本')
    expect(commitGitStaged).not.toHaveBeenCalled()
    pending.resolve({ ...repository('tree'), branch: 'feature', writeToken: 'updated' })
    await vi.waitFor(() => expect(view.diff.value?.content).toBe('新'))
    expect(view.repository.value?.branch).toBe('feature')
    expect(view.message.value).toBe('属于根目录')
    expect(view.historyRevision.value).toBe(1)
    view.dispose()
  })

  it('同工作树的子目录等待原标签写入完成，其他工作树不重读改动，已关闭标签不再响应', async () => {
    const pending = deferred<void>()
    const active = ref('parent')
    const parent = useGitWorkbench(() => active.value === 'parent')
    const child = useGitWorkbench(() => active.value === 'child')
    const other = useGitWorkbench(() => true)
    vi.mocked(loadGitRepository).mockImplementation(async id => repository(id === 'other' ? 'linked' : 'same'))
    vi.mocked(setGitStaged).mockReturnValueOnce(pending.promise)
    await parent.open('parent')
    await child.open('child')
    await other.open('other')
    child.message.value = '子项目的草稿'
    const write = parent.toggleStaged(unstaged)
    active.value = 'child'
    await nextTick()
    expect(child.peerWriting.value).toBe(true)
    await child.toggleStaged(staged)
    expect(setGitStaged).toHaveBeenCalledTimes(1)
    expect(loadGitRepository).toHaveBeenCalledTimes(3)
    pending.resolve()
    await write
    await nextTick()
    expect(child.peerWriting.value).toBe(false)
    expect(child.message.value).toBe('子项目的草稿')
    expect(vi.mocked(loadGitRepository).mock.calls.filter(([id]) => id === 'child')).toHaveLength(2)
    expect(vi.mocked(loadGitRepository).mock.calls.filter(([id]) => id === 'other')).toHaveLength(1)
    expect(other.historyRevision.value).toBe(0)
    parent.dispose()
    child.dispose()
    other.dispose()
    active.value = 'parent'
    await nextTick()
    expect(loadGitRepository).toHaveBeenCalledTimes(5)
  })

  it('写完后慢读回期间另一标签完成第二次写入，返回原页只展示第二次写入后的状态', async () => {
    const active = ref('root')
    const root = useGitWorkbench(() => active.value === 'root')
    const nested = useGitWorkbench(() => active.value === 'nested')
    const slow = deferred<GitRepository>()
    const final = { ...repository('shared'), branch: 'nested-update', writeToken: '第二次写入' }
    vi.mocked(loadGitRepository).mockResolvedValue(repository('shared'))
    vi.mocked(setGitStaged).mockResolvedValue(undefined)
    vi.mocked(switchGitBranch).mockResolvedValue(null)
    await root.open('root')
    await nested.open('nested')
    vi.mocked(loadGitRepository).mockReturnValueOnce(slow.promise)
    const stage = root.toggleStaged(unstaged)
    await vi.waitFor(() => expect(root.repositoryLoading.value).toBe(true))
    active.value = 'nested'
    await nextTick()
    await vi.waitFor(() => expect(nested.repositoryLoading.value).toBe(false))
    vi.mocked(loadGitRepository).mockResolvedValue(final)
    const request: BranchRequest = { name: final.branch, create: true, expected: 'snapshot-shared', targetOid: null }
    expect(await nested.switchBranch(request)).toBe(true)
    active.value = 'root'
    await nextTick()
    expect(root.writing.value).toBe('stage')
    slow.resolve(repository('shared'))
    await stage
    expect(root.repository.value?.branch).toBe(final.branch)
    expect(root.repository.value?.writeToken).toBe(final.writeToken)
    expect(root.historyRevision.value).toBe(1)
    expect(root.writing.value).toBeNull()
    root.dispose()
    nested.dispose()
  })

  it('后台提交结束时当前关联工作树只检查历史引用，保持自己的分支与选择', async () => {
    const first = useGitWorkbench(() => false)
    const second = useGitWorkbench(() => true)
    vi.mocked(loadGitRepository).mockImplementation(async id => repository(id))
    await first.open('main-worktree')
    await second.open('linked-worktree')
    first.message.value = '完成修改'
    vi.mocked(commitGitStaged).mockResolvedValueOnce(null)
    await first.commit('身份版本')
    expect(second.historyRevision.value).toBe(1)
    expect(second.repository.value?.branch).toBe('linked-worktree')
    expect(loadGitRepository).toHaveBeenCalledTimes(3)
    first.dispose()
    second.dispose()
  })

  it('窗口恢复时读回失败撤销旧快照，保留之前的写入错误供用户核对', async () => {
    const view = useGitWorkbench()
    vi.mocked(loadGitRepository).mockResolvedValueOnce(repository('ready')).mockResolvedValueOnce(repository('ready'))
      .mockRejectedValueOnce('目录离线')
    vi.mocked(commitGitStaged).mockRejectedValueOnce('钩子拒绝')
    await view.open('offline')
    view.message.value = '失败后保留'
    await view.commit('身份版本')
    await view.synchronize()
    expect(view.repository.value).toBeNull()
    expect(view.repositoryError.value).toContain('目录离线')
    expect(view.feedback.value?.text).toContain('钩子拒绝')
    expect(view.message.value).toBe('失败后保留')
    view.dispose()
  })

  it('重新打开正在提交的标签时，写入完成通知不会吞掉钩子的错误', async () => {
    const pending = deferred<string | null>()
    vi.mocked(loadGitRepository).mockResolvedValue(repository('reopened'))
    vi.mocked(commitGitStaged).mockReturnValueOnce(pending.promise)
    const original = useGitWorkbench(() => true)
    await original.open('reopened')
    original.message.value = '原始说明'
    const write = original.commit('身份版本')
    original.dispose()
    const reopened = useGitWorkbench(() => true)
    const read = reopened.open('reopened')
    pending.reject(new Error('钩子拒绝了本次提交'))
    await Promise.all([write, read])
    expect(reopened.feedback.value?.text).toContain('钩子拒绝了本次提交')
    expect(reopened.message.value).toBe('原始说明')
    expect(loadGitRepository).toHaveBeenCalledTimes(2)
    reopened.dispose()
  })
})
