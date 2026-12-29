import { beforeEach, describe, expect, it, vi } from 'vitest'
import { reactive } from 'vue'
import type { GitRepository } from '@/lib/git'
import { loadGitLocalBranches, type BranchRequest, type LocalBranches } from '@/lib/gitBranches'
import { useGitBranches, type BranchMenuProps } from './useGitBranches'

// 只模拟桌面读取，写入必须经测试工作台接收；不打开或修改任何真实仓库。
vi.mock('@/lib/gitBranches', () => ({ loadGitLocalBranches: vi.fn() }))
/** 切换预览开关只改变确认权限，列表沿用相同的隔离样本。 */
let preview = false
vi.mock('@/lib/git', () => ({ get previewGit() { return preview } }))

/** 同一文件同时有已暂存和未暂存改动，另有未跟踪文件。 */
function repository(): GitRepository {
  return {
    root: '样例工作树', branch: 'main', headState: 'branch', writeToken: '状态 A',
    changes: [
      { path: 'a', status: 'M', originalPath: null, layer: 'staged' },
      { path: 'a', status: 'M', originalPath: null, layer: 'unstaged' },
      { path: 'b', status: '?', originalPath: null, layer: 'untracked' },
    ],
  }
}

/** 当前项也有占用路径，其他工作树可以是完全不同的目录。 */
function branches(): LocalBranches {
  return {
    branches: [
      { name: 'main', oid: 'a'.repeat(40), worktreePath: '样例工作树' },
      { name: 'feat/中文', oid: 'b'.repeat(40), worktreePath: null },
      { name: 'fix', oid: 'c'.repeat(40), worktreePath: '另一工作树' },
    ],
    blockedReason: null,
  }
}

/** 复用工作台的响应式属性契约，方便在加载中或确认前模拟标签、快照变化。 */
function setup() {
  const write = vi.fn<(request: BranchRequest) => Promise<boolean>>().mockResolvedValue(true)
  const props = reactive<BranchMenuProps>({
    projectId: 'A', repository: repository(), active: true, disabled: false, switchBranch: write,
  })
  return { props, write, menu: useGitBranches(props) }
}

/** 手动控制桌面响应顺序，测试不依赖定时器和磁盘速度。 */
function deferred() {
  let resolve!: (result: LocalBranches) => void
  let reject!: (reason: string) => void
  const promise = new Promise<LocalBranches>((accept, fail) => { resolve = accept; reject = fail })
  return { promise, resolve, reject }
}

beforeEach(() => {
  vi.resetAllMocks()
  preview = false
  vi.mocked(loadGitLocalBranches).mockResolvedValue(branches())
})

describe('本地分支列表和确认', () => {
  it('置顶当前分支不改变桌面原始顺序，也不强行显示已被过滤的当前分支', async () => {
    const { menu } = setup()
    const result = branches()
    result.branches.reverse()
    vi.mocked(loadGitLocalBranches).mockResolvedValueOnce(result)
    await menu.load()
    expect(menu.filtered.value.map(branch => branch.name)).toEqual(['main', 'fix', 'feat/中文'])
    expect(result.branches[0].name).toBe('fix')
    menu.query.value = 'f'
    expect(menu.filtered.value.map(branch => branch.name)).toEqual(['fix', 'feat/中文'])
  })

  it('预览可查看两种确认页，即使直接调用确认也不会通知工作台写入', async () => {
    preview = true
    const { menu, write } = setup()
    await menu.load()
    menu.choose(menu.filtered.value[1])
    expect(menu.choice.value).not.toBeNull()
    expect(menu.canConfirm.value).toBe(false)
    menu.confirm()
    menu.back()
    menu.choose('create')
    menu.newName.value = 'feature/new'
    expect(menu.invalidName.value).toBe('')
    expect(menu.canConfirm.value).toBe(false)
    menu.confirm()
    expect(write).not.toHaveBeenCalled()
  })

  it('打开才查询，筛选不请求桌面，不可选择当前或已占用分支', async () => {
    const { menu, write } = setup()
    expect(loadGitLocalBranches).not.toHaveBeenCalled()
    await menu.load()
    expect(menu.summary.value).toBe('已暂存 1 · 未暂存 1 · 未跟踪 1')
    expect(menu.headLabel.value).toBe('main')
    const [current, free, busy] = menu.filtered.value
    expect(menu.isCurrent(current)).toBe(true)
    expect(menu.isCurrent(busy)).toBe(false)
    menu.choose(current)
    menu.choose(busy)
    expect(menu.choice.value).toBeNull()
    menu.query.value = ' FEAT/中 '
    expect(menu.filtered.value).toEqual([free])
    expect(vi.mocked(loadGitLocalBranches).mock.calls).toEqual([['A', '状态 A']])
    menu.choose(free)
    expect(write).not.toHaveBeenCalled()
    menu.back()
    expect(menu.query.value).toBe(' FEAT/中 ')
    expect(menu.canConfirm.value).toBe(false)
  })

  it('仅显式确认提交一次，保留完整目标和查询时令牌，工作台返回前面板就已关闭', async () => {
    const { menu, write } = setup()
    await menu.load()
    menu.choose(menu.filtered.value[1])
    const pending = menu.confirm()
    expect(menu.visible.value).toBe(false)
    expect(menu.choice.value).toBeNull()
    menu.confirm()
    expect(vi.mocked(write).mock.calls).toEqual([[
      { expected: '状态 A', create: false, name: 'feat/中文', targetOid: 'b'.repeat(40) },
    ]])
    expect(await pending).toBe(true)
  })

  it('分离 HEAD 即使与已有分支同名也不误判，能切换或从当前提交新建', async () => {
    const { menu, props, write } = setup()
    props.repository = { ...repository(), branch: 'feat/中文', headState: 'detached', changes: [] }
    await menu.load()
    expect(menu.headLabel.value).toContain('分离 HEAD')
    expect(menu.summary.value).toBe('工作区干净')
    const target = menu.filtered.value[1]
    expect(menu.isCurrent(target)).toBe(false)
    menu.choose(target)
    expect(menu.canConfirm.value).toBe(true)
    menu.back()
    menu.query.value = 'feature/保留当前提交'
    menu.choose('create')
    expect(menu.newName.value).toBe(menu.query.value)
    expect(write).not.toHaveBeenCalled()
    await menu.confirm()
    expect(write).toHaveBeenCalledWith({ expected: '状态 A', name: 'feature/保留当前提交', create: true, targetOid: null })
  })

  it('新建检查未筛选的完整列表和常见非法名称，不自动修剪或改写分支名', async () => {
    const { menu, write } = setup()
    await menu.load()
    menu.query.value = '无匹配项'
    menu.choose('create')
    for (const name of ['', 'HEAD', '-main', '.a', 'a/.b', 'f.lock', 'a..b', 'a@{b', 'a.', 'a//b', '/a', 'a/',
      ' main', 'a ', 'a\nb', 'a~', 'a^', 'a:', 'a?', 'a*', 'a[', 'a\\', 'main', 'feat', 'fix/one']) {
      menu.newName.value = name
      expect(menu.invalidName.value, name).not.toBe('')
      expect(menu.canConfirm.value, name).toBe(false)
      menu.confirm()
    }
    expect(write).not.toHaveBeenCalled()
    menu.newName.value = 'feat/新分支-1.0'
    expect(menu.invalidName.value).toBe('')
    expect(menu.canConfirm.value).toBe(true)
    menu.back()
    expect(menu.newName.value).toBe('')
  })

  it('输入阶段拒绝桌面版保留名、完整引用、对象标识和 Windows 大小写重名', async () => {
    const { menu, write } = setup()
    await menu.load()
    menu.choose('create')
    for (const name of ['@', '(detached)', 'Head', 'ORIG_HEAD', 'fetch_head', 'AUTO_MERGE', 'rebase_head',
      'refs/heads/qa', 'REFS/tags/v1', 'f'.repeat(40), 'A'.repeat(64), 'Main', 'FEAT/中文', '　中文']) {
      menu.newName.value = name
      expect(menu.invalidName.value, name).not.toBe('')
      expect(menu.canConfirm.value, name).toBe(false)
      menu.confirm()
    }
    expect(write).not.toHaveBeenCalled()
    menu.newName.value = 'feat/HEAD'
    expect(menu.canConfirm.value).toBe(true)
  })

  it.each(['未首次提交', '冲突', '操作进行中'])('%s 时保留本地分支列表和禁止操作的具体原因', async scenario => {
    const { menu, props, write } = setup()
    const snapshot = branches()
    if (scenario === '未首次提交') props.repository.headState = 'unborn'
    else if (scenario === '冲突') props.repository.changes[0].status = 'U'
    else snapshot.blockedReason = '变基操作进行中，请先完成变基。'
    vi.mocked(loadGitLocalBranches).mockResolvedValueOnce(snapshot)
    await menu.load()
    expect(menu.blockedReason.value).toContain(scenario === '未首次提交' ? '首次提交' : scenario)
    expect(menu.filtered.value.length).toBe(3)
    menu.choose('create')
    menu.choose(menu.filtered.value[1])
    expect(menu.choice.value).toBeNull()
    menu.confirm()
    expect(write).not.toHaveBeenCalled()
  })

  it('允许在没有本地分支的分离 HEAD 上新建，空列表不同于读取失败', async () => {
    const { menu, props } = setup()
    props.repository.headState = 'detached'
    vi.mocked(loadGitLocalBranches).mockResolvedValueOnce({ branches: [], blockedReason: null })
    await menu.load()
    expect(menu.error.value).toBe('')
    expect(menu.filtered.value).toEqual([])
    menu.choose('create')
    menu.newName.value = 'save'
    expect(menu.canConfirm.value).toBe(true)
  })
})

describe('分支面板的生命周期', () => {
  it('读取失败可重试，加载前和加载中都不能发起写入', async () => {
    const { menu, props } = setup()
    props.active = false
    await menu.load()
    expect(loadGitLocalBranches).not.toHaveBeenCalled()
    props.active = true
    vi.mocked(loadGitLocalBranches).mockRejectedValueOnce('列表已变化，请刷新。')
    const first = menu.load()
    menu.choose('create')
    expect(menu.choice.value).toBeNull()
    expect(menu.loading.value).toBe(true)
    await first
    expect(menu.error.value).toContain('请刷新')
    expect(menu.loading.value).toBe(false)
    await menu.load()
    expect(menu.error.value).toBe('')
    expect(menu.filtered.value.length).toBe(3)
  })

  it.each(['成功', '失败'])('同仓关闭再打开，迟到的%s响应不能覆盖新结果', async outcome => {
    const { menu } = setup()
    const slow = deferred()
    vi.mocked(loadGitLocalBranches).mockReturnValueOnce(slow.promise)
    const first = menu.load()
    menu.close()
    await menu.load()
    if (outcome === '成功') slow.resolve({ branches: [], blockedReason: '旧状态' })
    else slow.reject('旧错误')
    await first
    expect(menu.filtered.value.length).toBe(3)
    expect(menu.error.value).toBe('')
    expect(menu.blockedReason.value).toBe('')
  })

  it('切仓后旧请求的结束不会清除新请求的加载状态', async () => {
    const { props, menu } = setup()
    const a = deferred()
    const b = deferred()
    vi.mocked(loadGitLocalBranches).mockReturnValueOnce(a.promise).mockReturnValueOnce(b.promise)
    const old = menu.load()
    props.projectId = 'B'
    props.repository = { ...repository(), writeToken: '状态 B' }
    expect(menu.visible.value).toBe(false)
    const fresh = menu.load()
    a.reject('A 已过期')
    await old
    expect(menu.loading.value).toBe(true)
    expect(menu.error.value).toBe('')
    b.resolve(branches())
    await fresh
    expect(loadGitLocalBranches).toHaveBeenLastCalledWith('B', '状态 B')
    expect(menu.loading.value).toBe(false)
  })

  it.each(['项目切换', '标签失活', '写入中', '重读快照', '令牌变化'])('%s 后撤销待确认目标，重新打开也不能点旧行', async cause => {
    const { props, menu, write } = setup()
    await menu.load()
    const target = menu.filtered.value[1]
    menu.choose(target)
    if (cause === '项目切换') props.projectId = 'B'
    if (cause === '标签失活') props.active = false
    if (cause === '写入中') props.disabled = true
    if (cause === '重读快照') props.repository = repository()
    if (cause === '令牌变化') props.repository.writeToken = '新令牌'
    expect(menu.visible.value).toBe(false)
    expect(menu.canConfirm.value).toBe(false)
    menu.confirm()
    props.active = true
    props.disabled = false
    vi.mocked(loadGitLocalBranches).mockResolvedValueOnce(branches())
    await menu.load()
    menu.choose(target)
    expect(menu.choice.value).toBeNull()
    expect(write).not.toHaveBeenCalled()
  })
})
