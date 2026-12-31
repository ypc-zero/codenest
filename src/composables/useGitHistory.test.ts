import { beforeEach, describe, expect, it, vi } from 'vitest'
import { loadCommitDetail, loadCommitDiff, loadHistoryPage, loadHistoryRefs,
  type CommitDetail, type HistoryCommit, type HistoryFile, type HistoryPage, type HistoryRefs } from '@/lib/gitHistory'
import type { GitDiff } from '@/lib/git'
import { useGitHistory } from './useGitHistory'

// 人工控制各个读取完成的先后顺序，覆盖真实用户快速切换或离开时的竞态。
vi.mock('@/lib/gitHistory', () => ({
  loadHistoryRefs: vi.fn(), loadHistoryPage: vi.fn(), loadCommitDetail: vi.fn(), loadCommitDiff: vi.fn(),
}))

/** 建立已知父子关系的提交。名称也作为此单测中的对象标识。 */
function commit(oid: string, ...parents: string[]): HistoryCommit {
  return { oid, parents, subject: oid, author: '开发者', date: '2026-12-11T00:00:00Z' }
}

/** 合并提交与两条分支各自的首节点跨页，用于核对分页与选择。 */
const merge = commit('merge', 'base', 'side')
const base = commit('base', 'root')
const side = commit('side', 'root')
/** HEAD、本地分支、远端跟踪和标签的位置各不相同，且 HEAD 与 main 引用相同提交。 */
const refs: HistoryRefs = {
  head: 'merge',
  refs: [
    { kind: 'local', name: 'refs/heads/main', label: 'main', oid: 'merge' },
    { kind: 'local', name: 'refs/heads/topic', label: 'topic', oid: 'side' },
    { kind: 'remote', name: 'refs/remotes/origin/dev', label: 'origin/dev', oid: 'remote' },
    { kind: 'tag', name: 'refs/tags/v1', label: 'v1', oid: 'old' },
  ],
}
/** 可相对于两个父提交同名但内容不同的文件。 */
const file: HistoryFile = { path: '示例.ts', originalPath: null, status: 'M' }

/** 为某次提交与基准构造详情快照。 */
function detail(item: HistoryCommit, parent: string | null): CommitDetail {
  return { oid: item.oid, parents: item.parents, parent, message: item.subject, files: [file] }
}

/** 在用例内控制某个尚未完成的桌面读取。 */
function deferred<T>() {
  let resolve!: (value: T) => void
  let reject!: (error: Error) => void
  const promise = new Promise<T>((accept, fail) => { resolve = accept; reject = fail })
  return { promise, resolve, reject }
}

describe('Git 历史页的引用、图和详情', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(loadHistoryRefs).mockResolvedValue(refs)
    vi.mocked(loadHistoryPage).mockResolvedValue({ commits: [merge], hasMore: false })
    vi.mocked(loadCommitDetail).mockImplementation(async (_id, oid, parent) => detail(oid === merge.oid ? merge : side, parent))
  })

  it('标签定位到目标提交，标签消失后不能替换成其他引用', async () => {
    const view = useGitHistory()
    const old = commit('old', 'base')
    vi.mocked(loadHistoryPage).mockResolvedValueOnce({ commits: [old, base], hasMore: false })
    await view.open('A', 'refs/tags/v1')
    expect(loadHistoryPage).toHaveBeenCalledWith('A', ['old'], 0, 60)
    expect(view.selected.value?.oid).toBe('old')
    await view.open('A', 'refs/tags/missing')
    expect(view.selected.value).toBeNull()
    expect(view.listError.value).toContain('标签已不存在')
  })

  it('侧栏首次进入直接读取远端完整引用，慢响应不能覆盖随后选中的本地分支', async () => {
    const view = useGitHistory()
    const slow = deferred<HistoryRefs>()
    vi.mocked(loadHistoryRefs).mockReturnValueOnce(slow.promise)
    const old = view.open('A', 'refs/remotes/origin/dev')
    await view.open('A', 'refs/heads/topic')
    slow.resolve(refs)
    await old
    expect(view.scope.value).toBe('refs/heads/topic')
    expect(loadHistoryPage).toHaveBeenCalledExactlyOnceWith('A', ['side'], 0, 60)
    await view.open('A', 'refs/remotes/origin/dev')
    expect(view.remotes.value).toBe(true)
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['remote'], 0, 60)
    await view.open('A', '')
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['merge'], 0, 60)
  })

  it('本地目标消失时不把同名远端当作替代，切仓后也不复用旧筛选', async () => {
    const view = useGitHistory()
    await view.open('A', 'refs/heads/dev')
    expect(view.listError.value).toContain('已不存在')
    expect(loadHistoryPage).not.toHaveBeenCalled()
    await view.open('B')
    expect(view.scope.value).toBe('current')
    expect(loadHistoryPage).toHaveBeenCalledExactlyOnceWith('B', ['merge'], 0, 60)
  })

  it('只用可见分支启动遍历，隐藏所选远端时回退至当前 HEAD', async () => {
    const view = useGitHistory()
    await view.open('A')
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['merge'], 0, 60)
    expect(loadCommitDetail).not.toHaveBeenCalled()
    expect(loadCommitDiff).not.toHaveBeenCalled()
    await view.filter('all', false)
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['merge', 'side'], 0, 60)
    expect(view.labels.value.has('remote')).toBe(false)
    expect(view.labels.value.get('old')?.[0].kind).toBe('tag')
    await view.filter('all', true)
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['merge', 'remote', 'side'], 0, 60)
    await view.filter('refs/remotes/origin/dev', true)
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['remote'], 0, 60)
    await view.filter('refs/remotes/origin/dev', false)
    expect(view.scope.value).toBe('current')
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['merge'], 0, 60)
    expect(loadHistoryRefs).toHaveBeenCalledTimes(1)
  })

  it('翻页失败可以从同一起点重试，追加后仍显示原来选中的提交和图', async () => {
    vi.mocked(loadHistoryPage).mockResolvedValueOnce({ commits: [merge], hasMore: true })
      .mockRejectedValueOnce(new Error('分页失败')).mockResolvedValueOnce({ commits: [base, side], hasMore: false })
    const view = useGitHistory()
    await view.open('A')
    await view.selectCommit(merge)
    const firstRow = view.rows.value[0]
    await view.more()
    expect(view.listError.value).toContain('分页失败')
    await view.more()
    expect(vi.mocked(loadHistoryPage).mock.calls.slice(-2)).toEqual([['A', ['merge'], 1, 60], ['A', ['merge'], 1, 60]])
    expect(view.rows.value[0]).toBe(firstRow)
    expect(view.rows.value.map(row => row.graph.oid)).toEqual(['merge', 'base', 'side'])
    expect(view.selected.value?.oid).toBe('merge')
    expect(view.hasMore.value).toBe(false)
    expect(loadCommitDetail).toHaveBeenCalledTimes(1)
  })

  it('返回标签时只更新变化的引用，分页起点不变时保留已展开的列表、文件和父提交', async () => {
    vi.mocked(loadHistoryPage).mockResolvedValueOnce({ commits: [merge], hasMore: true })
      .mockResolvedValueOnce({ commits: [base, side], hasMore: false })
    vi.mocked(loadCommitDiff).mockResolvedValue({ kind: 'patch', content: '+保留内容' })
    const view = useGitHistory()
    await view.open('A')
    await view.more()
    await view.selectCommit(merge, 'side')
    await view.selectFile(file)
    const original = view.rows.value
    vi.mocked(loadHistoryRefs).mockResolvedValueOnce({
      ...refs, refs: [...refs.refs, { name: 'refs/heads/extra', label: 'extra', kind: 'local', oid: 'base' }],
    })
    await view.synchronize()
    expect(view.labels.value.get('base')?.[0].label).toBe('extra')
    expect(view.rows.value).toBe(original)
    expect(view.parent.value).toBe('side')
    expect(view.diff.value?.content).toBe('+保留内容')
    expect(loadHistoryPage).toHaveBeenCalledTimes(2)
  })

  it('全部分支的起点集合不变时，移动 HEAD 保留已翻页的行和选中详情', async () => {
    const view = useGitHistory()
    await view.open('A')
    vi.mocked(loadHistoryPage).mockResolvedValueOnce({ commits: [merge], hasMore: true })
      .mockResolvedValueOnce({ commits: [side, base], hasMore: false })
    await view.filter('all', true)
    await view.more()
    await view.selectCommit(side)
    const rows = view.rows.value
    const detail = view.detail.value
    vi.mocked(loadHistoryRefs).mockResolvedValueOnce({ ...refs, head: 'side' })
    await view.synchronize()
    expect(view.snapshot.value?.head).toBe('side')
    expect(view.rows.value).toBe(rows)
    expect(view.detail.value).toBe(detail)
    expect(loadHistoryPage).toHaveBeenCalledTimes(3)
  })

  it('外部切换 HEAD 或删除当前筛选分支后从正确起点重建历史', async () => {
    const view = useGitHistory()
    await view.open('A')
    vi.mocked(loadHistoryRefs).mockResolvedValueOnce({ ...refs, head: 'side' })
    vi.mocked(loadHistoryPage).mockResolvedValue({ commits: [side], hasMore: false })
    await view.synchronize()
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['side'], 0, 60)
    expect(view.rows.value[0].commit).toEqual(side)
    await view.filter('refs/heads/topic', false)
    vi.mocked(loadHistoryRefs).mockResolvedValueOnce({ head: 'base', refs: [] })
    await view.synchronize()
    expect(view.scope.value).toBe('current')
    expect(loadHistoryPage).toHaveBeenLastCalledWith('A', ['base'], 0, 60)
  })

  it('同步时引用读取失败会撤下过期历史，较慢的旧引用不能覆盖重试结果', async () => {
    const view = useGitHistory()
    await view.open('A')
    const slow = deferred<HistoryRefs>()
    vi.mocked(loadHistoryRefs).mockReturnValueOnce(slow.promise).mockRejectedValueOnce(new Error('目录已移动'))
    const old = view.synchronize()
    await view.synchronize()
    expect(view.snapshot.value).toBeNull()
    expect(view.rows.value).toEqual([])
    expect(view.listError.value).toContain('目录已移动')
    await view.open('A')
    slow.resolve({ head: 'stale', refs: [] })
    await old
    expect(view.snapshot.value?.head).toBe('merge')
  })

  it('切分支后忽略旧页，已不可见的选择不会恢复', async () => {
    const slow = deferred<HistoryPage>()
    vi.mocked(loadHistoryPage).mockResolvedValueOnce({ commits: [merge], hasMore: true })
      .mockReturnValueOnce(slow.promise).mockResolvedValueOnce({ commits: [side], hasMore: false })
    const view = useGitHistory()
    await view.open('A')
    await view.selectCommit(merge)
    const oldPage = view.more()
    await view.filter('refs/heads/topic', false)
    slow.resolve({ commits: [base], hasMore: true })
    await oldPage
    expect(view.rows.value.map(row => row.commit.oid)).toEqual(['side'])
    expect(view.selected.value).toBeNull()
    expect(view.hasMore.value).toBe(false)
  })

  it('并发切换父提交和同名文件时，旧补丁和旧详情均不能覆盖新选择', async () => {
    const slowDiff = deferred<GitDiff>()
    const slowDetail = deferred<CommitDetail>()
    vi.mocked(loadCommitDetail).mockResolvedValueOnce(detail(merge, 'side')).mockReturnValueOnce(slowDetail.promise)
      .mockResolvedValueOnce(detail(merge, 'side'))
    vi.mocked(loadCommitDiff).mockReturnValueOnce(slowDiff.promise).mockResolvedValueOnce({ kind: 'patch', content: '+来自第二父提交' })
    const view = useGitHistory()
    await view.open('A')
    await view.selectCommit(merge, 'side')
    const oldDiff = view.selectFile(file)
    const oldDetail = view.selectCommit(merge, 'base')
    await view.selectCommit(merge, 'side')
    await view.selectFile(file)
    slowDetail.resolve(detail(merge, 'base'))
    slowDiff.reject(new Error('旧文件失败'))
    await Promise.all([oldDetail, oldDiff])
    expect(loadCommitDiff).toHaveBeenLastCalledWith('A', 'merge', 'side', file)
    expect(view.parent.value).toBe('side')
    expect(view.diff.value?.content).toBe('+来自第二父提交')
    expect(view.diffError.value).toBe('')
  })

  it('连续点选同一提交或文件保留内容，失败后可重试，刷新仍重新读取', async () => {
    const pending = deferred<GitDiff>()
    vi.mocked(loadCommitDiff).mockReturnValueOnce(pending.promise)
      .mockResolvedValueOnce({ kind: 'patch', content: '+重试' })
    const view = useGitHistory()
    await view.open('A')
    await view.selectCommit(merge, 'side')
    const first = view.selectFile(file)
    await view.selectFile(file)
    expect(loadCommitDiff).toHaveBeenCalledTimes(1)
    pending.reject(new Error('第一次读取失败'))
    await first
    await view.selectFile(file)
    await view.selectCommit(merge)
    await view.selectFile(file)
    expect(loadCommitDetail).toHaveBeenCalledTimes(1)
    expect(loadCommitDiff).toHaveBeenCalledTimes(2)
    expect(view.parent.value).toBe('side')
    expect(view.diff.value?.content).toBe('+重试')
    await view.open('A')
    expect(loadCommitDetail).toHaveBeenCalledTimes(2)
  })

  it('旧仓库迟到的引用和销毁后返回的结果不触发新的分页', async () => {
    const slow = deferred<HistoryRefs>()
    const late = deferred<HistoryRefs>()
    vi.mocked(loadHistoryRefs).mockReturnValueOnce(slow.promise).mockResolvedValueOnce({ head: null, refs: [] }).mockReturnValueOnce(late.promise)
    const view = useGitHistory()
    const a = view.open('A')
    await view.open('B')
    slow.resolve(refs)
    await a
    expect(view.rows.value).toEqual([])
    expect(view.loading.value).toBe(false)
    const c = view.open('C')
    view.dispose()
    late.resolve(refs)
    await c
    expect(loadHistoryPage).not.toHaveBeenCalled()
  })
})
