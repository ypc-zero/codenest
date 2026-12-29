import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref } from 'vue'
import type { GitRepository } from '@/lib/git'
import type { LinkPreview, LinkRequest } from '@/lib/gitLinkUpstream'
import type { GitTracking } from '@/lib/gitRemote'
import { useGitLinkUpstream } from './useGitLinkUpstream'
import { useGitRemote } from './useGitRemote'

/** 保留真实命令封装，所有桌面请求只能进入可控的本地测试桩。 */
vi.mock('@tauri-apps/api/core', () => ({
  isTauri: () => true,
  invoke: (command: string, args: Record<string, string>) => ipc(command, args),
}))

/** 当前有未提交改动，关联只需要核对工作树版本，无须清空索引。 */
const repo: GitRepository = {
  root: 'D:/工作树/甲', branch: 'topic', headState: 'branch', writeToken: '索引版本',
  changes: [{ path: '草稿.txt', layer: 'staged', status: 'M', originalPath: null }],
}
/** 用不同名、带层级的分支以及分叉的 SHA-256 提交验证完整比较范围。 */
const view: LinkPreview = {
  root: repo.root, branch: repo.branch, remote: 'team', remoteBranch: 'feature/测试', upstream: 'team/feature/测试',
  head: 'a'.repeat(64), target: 'b'.repeat(64), ahead: 2, behind: 3, token: '原生预览版本',
}
/** 默认候选故意把同名分支排在首位，检测自动选择或按名称猜测目标的行为。 */
const branches = [repo.branch, view.remoteBranch]
/** 记录查询顺序并按用例精确控制在途请求。 */
const ipc = vi.fn<(command: string, args: Record<string, string>) => Promise<unknown>>()
/** 每个标签使用独立的 Vue 作用域，测试完成后释放全部同步监听。 */
const cleanups: Array<() => void> = []

/** 构造一个仍可切换项目、更新索引、改变跟踪状态以及模拟同树互斥的标签。 */
function setup(names = ['origin', 'team']) {
  /** 同一实例可被工作台用于另一个项目，不能复用上次的令牌。 */
  const project = ref('甲')
  /** 前后台切换独立于操作系统的窗口焦点。 */
  const active = ref(true)
  /** 每个用例都复制仓库对象，原地修改分支不会污染其他测试。 */
  const repository = ref<GitRepository | null>({ ...repo })
  /** 跟踪状态变为已关联、上游已丢失或查询中时，工作台会清空可选远端。 */
  const remotes = ref(names)
  /** 仅本地引用刷新也要撤销原确认。 */
  const revision = ref(1)
  /** 模拟另一个同根工作台写入或当前工作台读回。 */
  const updating = ref(false)
  /** 写入代理不访问任何真实仓库，并允许用例延迟回执。 */
  const linkUpstream = vi.fn<(request: LinkRequest) => Promise<void>>().mockResolvedValue(undefined)
  /** 模拟弹窗退出后回到顶栏按钮。 */
  const restoreFocus = vi.fn()
  /** 每个标签独占监听生命周期，允许在读取途中卸载。 */
  const scope = effectScope()
  /** 真实控制器直接订阅上述工作台状态。 */
  const state = scope.run(() => useGitLinkUpstream({
    projectId: () => project.value, active: () => active.value, repository, remotes, revision, updating, linkUpstream, restoreFocus,
  }))!
  cleanups.push(() => scope.stop())
  return { project, active, repository, remotes, revision, updating, linkUpstream, restoreFocus, scope, state }
}

/** 显式完成或拒绝一次任务，避免使用定时等待模拟返回次序。 */
function pending<T>() {
  /** 由用例决定实际完成时机。 */
  let resolve!: (value: T) => void
  /** 原生端可能直接用中文字符串拒绝任务。 */
  let reject!: (reason: string) => void
  /** 被测逻辑持有的同一个异步结果。 */
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail })
  return { promise, resolve, reject }
}

/** open 按入口契约同步返回，排空其内部 IPC 代理与结果回填的微任务。 */
async function settle() {
  for (let turn = 0; turn < 6; turn++) await nextTick()
}

/** 用户预选远端、选中不同名分支并进入确认，尚未发出任何写入。 */
async function review(state: ReturnType<typeof useGitLinkUpstream>) {
  state.open(view.remote)
  await settle()
  await state.chooseBranch(view.remoteBranch)
  state.review()
  expect(state.canConfirm.value).toBe(true)
}

describe('关联已有上游的选择和确认', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    ipc.mockImplementation(async (command, { remote, remoteBranch }) => {
      if (command === 'git_upstream_choices') return branches
      if (command === 'git_upstream_preview') return { ...view, remote, remoteBranch, upstream: remote + '/' + remoteBranch }
      throw new Error('未授权命令 ' + command)
    })
  })
  afterEach(() => {
    for (const cleanup of cleanups.splice(0)) cleanup()
    vi.unstubAllGlobals()
  })

  it('多远端先手选，预览与返回不写入，确认只交付一次已核对的四项参数', async () => {
    /** 工作台只应收到最终关联请求，预览不能假借它执行获取或推送。 */
    const { state, linkUpstream, restoreFocus } = setup()
    state.open()
    state.open('origin')
    expect(state.opened.value).toBe(true)
    expect(state.remote.value).toBe('')
    expect(ipc).not.toHaveBeenCalled()
    await state.chooseRemote('team')
    await state.chooseBranch('任意输入')
    expect(state.remoteBranch.value).toBe('')
    expect(state.canReview.value).toBe(false)
    await state.chooseBranch(view.remoteBranch)
    await state.chooseBranch(view.remoteBranch)
    expect(state.preview.value).toEqual(view)
    await state.confirm()
    state.review()
    await state.chooseRemote('origin')
    await state.chooseBranch(repo.branch)
    state.back()
    await state.confirm()
    expect(linkUpstream).not.toHaveBeenCalled()
    expect(ipc.mock.calls).toEqual([
      ['git_upstream_choices', { projectId: '甲', expected: repo.writeToken, remote: 'team' }],
      ['git_upstream_preview', { projectId: '甲', expected: repo.writeToken, remote: 'team', remoteBranch: view.remoteBranch }],
    ])
    state.review()
    await Promise.all([state.confirm(), state.confirm()])
    expect(linkUpstream).toHaveBeenCalledExactlyOnceWith({
      expected: repo.writeToken, remote: view.remote, remoteBranch: view.remoteBranch, token: view.token,
    })
    expect(state.opened.value).toBe(false)
    expect(state.preview.value).toBeNull()
    expect(restoreFocus).not.toHaveBeenCalled()
    state.restoreFocus()
    state.restoreFocus()
    expect(restoreFocus).toHaveBeenCalledOnce()
  })

  it('单远端仅自动读取候选，唯一同名分支仍需选择，过期预选不得改投其他远端', async () => {
    /** 唯一分支和本地分支同名且已同步，仍允许单独建立跟踪关系。 */
    const { state } = setup(['team'])
    state.open('已移除')
    expect(state.problem.value).toContain('远端')
    expect(ipc).not.toHaveBeenCalled()
    ipc.mockResolvedValueOnce([repo.branch]).mockResolvedValueOnce({
      ...view, remoteBranch: repo.branch, upstream: 'team/topic', head: '1'.repeat(40), target: '1'.repeat(40), ahead: 0, behind: 0,
    })
    state.reload()
    await settle()
    expect(state.remote.value).toBe('team')
    expect(state.remoteBranch.value).toBe('')
    expect(ipc).toHaveBeenCalledOnce()
    await state.chooseBranch(repo.branch)
    expect(state.canReview.value).toBe(true)
    expect(state.preview.value?.ahead).toBe(0)
  })

  it('无可用仓库版本、无可用远端、后台、更新中或未检出普通分支时不打开', () => {
    /** 入口即使被绕过也不能为不适用的项目预检。 */
    const { state, repository, project, remotes, active, updating } = setup()
    for (const invalid of [null, { ...repo, headState: 'detached' }, { ...repo, headState: 'unborn' },
      { ...repo, branch: '' }, { ...repo, root: '' }, { ...repo, writeToken: ' ' }] as const) {
      repository.value = invalid
      state.open()
      expect(state.opened.value).toBe(false)
    }
    repository.value = { ...repo }
    for (const names of [[], ['.', '', '-v', 'https://example.invalid']]) {
      remotes.value = names
      state.open()
      expect(state.opened.value).toBe(false)
    }
    remotes.value = ['team']
    active.value = false
    state.open()
    active.value = true
    updating.value = true
    state.open()
    updating.value = false
    project.value = ''
    state.open()
    expect(ipc).not.toHaveBeenCalled()
    expect(state.opened.value).toBe(false)
  })

  it('接入现有跟踪状态时区分上游已丢失和从未配置，已有上游恢复后立即撤销确认', async () => {
    /** 即使远端名单存在，已配置但本机引用丢失的上游也不允许重新关联。 */
    const gone: GitTracking = {
      root: repo.root, branch: repo.branch, headState: 'branch', state: 'gone', remotes: ['origin', 'team'],
      upstream: 'origin/topic', upstreamRemote: 'origin', ahead: null, behind: null,
    }
    ipc.mockResolvedValueOnce(gone)
    /** 复用工作台实际订阅关系，不依赖尚未接入的新菜单入口。 */
    const scope = effectScope()
    /** 两个控制器必须使用同一个项目、仓库与引用版本。 */
    const context = { active: () => true, repository: ref(repo), revision: ref(0), updating: ref(false) }
    /** 获取和关联各自有独立的写入代理，跟踪查询不能触发任一写操作。 */
    const fetchRemote = vi.fn()
    /** 记录用户未真正确认时的关联写入次数。 */
    const linkUpstream = vi.fn()
    /** 从真实跟踪查询派生候选，避免将全部已配置远端当作无上游的证据。 */
    const { menu, state } = scope.run(() => {
      /** 现有工作台只在跟踪结果可靠且未配置上游时提供发布远端。 */
      const menu = useGitRemote({ ...context, project: () => ({ id: '甲', path: repo.root }), fetchRemote })
      /** 关联入口共享资格判断，独立选择待关联的分支。 */
      const state = useGitLinkUpstream({ ...context, remotes: menu.publishRemotes, projectId: () => '甲', linkUpstream, restoreFocus: vi.fn() })
      return { menu, state }
    })!
    cleanups.push(() => scope.stop())
    await menu.waitForTracking()
    state.open('team')
    expect(state.opened.value).toBe(false)
    ipc.mockResolvedValueOnce({ ...gone, state: 'none', upstream: null, upstreamRemote: null })
    context.revision.value++
    await nextTick()
    await menu.waitForTracking()
    await review(state)
    menu.tracking.value = { ...gone, state: 'tracking', ahead: 0, behind: 0 }
    await state.confirm()
    expect(state.canConfirm.value || state.canReload.value).toBe(false)
    expect(fetchRemote).not.toHaveBeenCalled()
    expect(linkUpstream).not.toHaveBeenCalled()
    expect(ipc.mock.calls.map(([name]) => name)).toEqual(['git_tracking', 'git_tracking', 'git_upstream_choices', 'git_upstream_preview'])
  })

  it('筛选整份清单，不预选搜索结果，筛选变化不能留下旧分支的确认资格', async () => {
    /** 测试只读筛选，不为每次按键请求原生端。 */
    const { state } = setup()
    ipc.mockResolvedValueOnce([...Array.from({ length: 600 }, (_, index) => 'feature/' + index), view.remoteBranch])
    state.open('team')
    await settle()
    state.search.value = 'FEATURE/测试'
    expect(state.filtered.value).toEqual([view.remoteBranch])
    await state.chooseBranch('feature/2')
    expect(state.preview.value).toBeNull()
    expect(ipc).toHaveBeenCalledOnce()
    await state.chooseBranch(view.remoteBranch)
    state.search.value = '无结果'
    expect(state.filtered.value).toEqual([])
    expect(state.preview.value).toBeNull()
    expect(state.canReview.value).toBe(false)
    expect(ipc).toHaveBeenCalledTimes(2)
  })

  it('空清单与异常清单分开处理，原生错误在手动重读前保留', async () => {
    /** 空清单提示先获取，损坏的清单不可成为候选。 */
    const { state, revision } = setup(['team'])
    ipc.mockResolvedValueOnce([])
    state.open()
    await settle()
    expect(state.choices.value).toEqual([])
    expect(state.problem.value).toBe('')
    for (const malformed of [null, 'main', ['HEAD'], ['refs/heads/topic'], ['有效', 1], ['']]) {
      state.close()
      ipc.mockResolvedValueOnce(malformed)
      state.open()
      await settle()
      expect(state.problem.value).toContain('清单')
      expect(state.choices.value).toEqual([])
    }
    ipc.mockRejectedValueOnce('无法读取跟踪引用。')
    state.reload()
    await settle()
    revision.value++
    expect(state.problem.value).toBe('无法读取跟踪引用。')
    state.reload()
    await settle()
    expect(state.choices.value).toEqual(branches)
    expect(state.problem.value).toBe('')
  })

  it('拒绝工作树、分支、远端、完整编号、计数或令牌不匹配的预览', async () => {
    /** 每个错误均基于其他字段完全一致的有效预览，避免无关校验掩盖问题。 */
    const { state, linkUpstream } = setup()
    for (const change of [
      { root: '别处' }, { branch: '其他' }, { remote: 'origin' }, { remoteBranch: 'topic' }, { upstream: 'team/topic' },
      { head: 'a'.repeat(8) }, { head: 'a'.repeat(40) }, { target: '0'.repeat(64) }, { target: 'z'.repeat(64) },
      { head: view.target }, { ahead: 0, behind: 0 }, { ahead: -1 }, { behind: 1.2 }, { ahead: Number.MAX_SAFE_INTEGER + 1 },
      { token: ' ' }, { token: null }, { token: 1 },
    ]) {
      state.open('team')
      await settle()
      ipc.mockResolvedValueOnce({ ...view, ...change })
      await state.chooseBranch(view.remoteBranch)
      state.review()
      await state.confirm()
      expect(state.problem.value).toContain('预览')
      expect(state.preview.value).toBeNull()
      expect(state.confirming.value).toBe(false)
      state.close()
    }
    expect(linkUpstream).not.toHaveBeenCalled()
  })

  it('预览拒绝后保留原始原因，不能通过重复选中旧分支重试', async () => {
    /** 即使已经成功看过另一条分支，改选失败后也不能沿用旧令牌。 */
    const { state, linkUpstream } = setup(['team'])
    state.open()
    await settle()
    await state.chooseBranch(repo.branch)
    expect(state.canReview.value).toBe(true)
    ipc.mockRejectedValueOnce('本机跟踪引用已移除。')
    await state.chooseBranch(view.remoteBranch)
    await state.chooseBranch(repo.branch)
    state.review()
    await state.confirm()
    expect(state.problem.value).toBe('本机跟踪引用已移除。')
    expect(state.preview.value).toBeNull()
    expect(ipc).toHaveBeenCalledTimes(3)
    expect(linkUpstream).not.toHaveBeenCalled()
  })

  it('换远端及取消后重开时，迟到的候选和读取失败不能覆盖本次选择', async () => {
    /** 三次读取前两次均延迟，最后重新打开同一远端以验证请求序号。 */
    const { state } = setup()
    /** 最早的同名远端返回已过时的清单。 */
    const oldest = pending<string[]>()
    /** 中途切换到另一个远端，模拟迟到的原生错误。 */
    const middle = pending<string[]>()
    ipc.mockReturnValueOnce(oldest.promise).mockReturnValueOnce(middle.promise)
    state.open('team')
    state.open('team')
    /** 切换时不等待旧请求，关闭也不假设读取会立刻终止。 */
    const switching = state.chooseRemote('origin')
    state.close()
    state.open('team')
    await settle()
    oldest.resolve(['过期候选'])
    middle.reject('过期错误')
    await switching
    await settle()
    expect(state.choices.value).toEqual(branches)
    expect(state.remote.value).toBe('team')
    expect(state.problem.value).toBe('')
    expect(state.loading.value).toBe(false)
    expect(ipc).toHaveBeenCalledTimes(3)
  })

  it('分支往返改选后，仅最后一次预览可解除忙碌并交付令牌', async () => {
    /** 同名的两次请求返回顺序颠倒，中途失败也不能覆盖最终选择。 */
    const { state, linkUpstream } = setup(['team'])
    state.open()
    await settle()
    /** 第一轮同名预览迟到，必须丢弃。 */
    const first = pending<LinkPreview>()
    /** 中间分支返回的错误不属于再次选回的目标。 */
    const middle = pending<LinkPreview>()
    /** 最后一次预览携带独立的确认令牌。 */
    const last = pending<LinkPreview>()
    ipc.mockReturnValueOnce(first.promise).mockReturnValueOnce(middle.promise).mockReturnValueOnce(last.promise)
    /** 保留前两次读取的完成信号，以便在第三次返回前检查忙碌状态。 */
    const stale = [state.chooseBranch(view.remoteBranch), state.chooseBranch(repo.branch)]
    /** 截止该请求返回前，确认按钮始终不可用。 */
    const latest = state.chooseBranch(view.remoteBranch)
    middle.reject('其他分支的错误')
    await stale[1]
    expect(state.loading.value).toBe(true)
    last.resolve({ ...view, token: '最后的令牌' })
    await latest
    first.resolve(view)
    await stale[0]
    state.review()
    await state.confirm()
    expect(linkUpstream).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ token: '最后的令牌' }))
    expect(state.problem.value).toBe('')
  })

  it('异步预览期间关闭、卸载、换项目、失焦或刷新，迟到的成功不能恢复旧确认', async () => {
    vi.stubGlobal('window', new EventTarget())
    for (const action of ['关闭', '卸载', '换项目', '失焦', '刷新', '换远端']) {
      /** 每个操作均发生在原生预览已发出而尚未返回的间隙。 */
      const { state, project, revision, scope, linkUpstream } = setup()
      state.open('team')
      await settle()
      /** 控制被废弃的原始查询。 */
      const delayed = pending<LinkPreview>()
      ipc.mockReturnValueOnce(delayed.promise)
      /** 等待测试主动放行本次预览。 */
      const reading = state.chooseBranch(view.remoteBranch)
      if (action === '关闭') state.close()
      if (action === '卸载') scope.stop()
      if (action === '换项目') project.value = '乙'
      if (action === '失焦') window.dispatchEvent(new Event('blur'))
      if (action === '刷新') revision.value++
      if (action === '换远端') await state.chooseRemote('origin')
      delayed.resolve(view)
      await reading
      state.review()
      await state.confirm()
      expect(state.preview.value).toBeNull()
      expect(linkUpstream).not.toHaveBeenCalled()
      state.close()
    }
  })

  it('索引、检出分支、仓库对象、同树互斥和远端名单的同步变化都撤销确认', async () => {
    for (const action of ['索引', '分支', '根目录', '分离', '重读', '写锁', '撤销候选', '新增远端', '引用']) {
      /** 复现工作台可能原地改动或整体替换快照的情况。 */
      const { state, repository, updating, remotes, revision, linkUpstream } = setup(['team'])
      await review(state)
      if (action === '索引') repository.value!.writeToken = '其他版本'
      if (action === '分支') repository.value!.branch = '其他'
      if (action === '根目录') repository.value!.root = '其他工作树'
      if (action === '分离') repository.value!.headState = 'detached'
      if (action === '重读') repository.value = { ...repo }
      if (action === '写锁') updating.value = true
      if (action === '撤销候选') remotes.value = []
      if (action === '新增远端') remotes.value.push('另一远端')
      if (action === '引用') revision.value++
      expect(state.confirming.value).toBe(false)
      expect(state.problem.value).toContain('重新读取')
      expect(state.preview.value).toBeNull()
      updating.value = false
      await state.confirm()
      expect(linkUpstream).not.toHaveBeenCalled()
      state.close()
    }
  })

  it('切换项目或隐藏标签后不再回填焦点，窗口失焦则保留需要重新核对的提示', async () => {
    vi.stubGlobal('window', new EventTarget())
    /** 同一个控制器重复打开，确认项目和标签各自的失效边界。 */
    const { state, project, active, restoreFocus, linkUpstream } = setup()
    await review(state)
    project.value = '乙'
    expect(state.opened.value).toBe(false)
    state.restoreFocus()
    await review(state)
    active.value = false
    active.value = true
    expect(state.opened.value).toBe(false)
    state.restoreFocus()
    expect(restoreFocus).not.toHaveBeenCalled()
    await review(state)
    window.dispatchEvent(new Event('blur'))
    expect(state.problem.value).toContain('焦点')
    await state.confirm()
    expect(linkUpstream).not.toHaveBeenCalled()
  })

  it('退出动画结束前重新打开，旧焦点回调不抢焦点也不清除新弹窗的归属', () => {
    /** 重现快速关闭后由同一菜单再次打开的次序。 */
    const { state, restoreFocus } = setup()
    state.open()
    state.close()
    state.open()
    state.restoreFocus()
    expect(restoreFocus).not.toHaveBeenCalled()
    state.close()
    state.restoreFocus()
    expect(restoreFocus).toHaveBeenCalledOnce()
  })

  it('写入期间不能关闭、返回或重新确认，读回与失焦也不能提前释放忙碌状态', async () => {
    vi.stubGlobal('window', new EventTarget())
    /** 模拟工作台在原生命令结束后继续读回本机配置。 */
    const { state, active, updating, revision, remotes, linkUpstream } = setup()
    await review(state)
    /** 直到手动完成读回才允许关闭。 */
    const operation = pending<void>()
    linkUpstream.mockReturnValueOnce(operation.promise)
    /** 同步置忙必须发生在第一次等待之前。 */
    const writing = state.confirm()
    updating.value = true
    revision.value++
    remotes.value = []
    window.dispatchEvent(new Event('blur'))
    state.close()
    state.back()
    state.open('origin')
    await state.confirm()
    expect(state.opened.value && state.confirming.value && state.applying.value).toBe(true)
    expect(state.preview.value).toEqual(view)
    active.value = false
    expect(state.opened.value).toBe(false)
    expect(state.applying.value).toBe(true)
    active.value = true
    expect(state.opened.value).toBe(true)
    updating.value = false
    operation.resolve()
    await writing
    expect(state.applying.value || state.opened.value).toBe(false)
    expect(linkUpstream).toHaveBeenCalledOnce()
  })

  it('写入异常原样保留，刷新后重新选择也不能复用旧确认或旧令牌', async () => {
    /** 拒绝返回前后工作台均可能递增刷新版本。 */
    const { state, revision, repository, linkUpstream } = setup(['team'])
    await review(state)
    linkUpstream.mockImplementationOnce(async () => {
      revision.value++
      throw new Error('本地配置被占用。')
    })
    await state.confirm()
    repository.value = { ...repo, writeToken: '新工作树' }
    expect(state.problem.value).toBe('本地配置被占用。')
    expect(state.opened.value).toBe(true)
    expect(state.preview.value).toBeNull()
    await state.confirm()
    state.reload()
    await settle()
    expect(state.remoteBranch.value).toBe('')
    ipc.mockResolvedValueOnce({ ...view, token: '新预览' })
    await state.chooseBranch(view.remoteBranch)
    await state.confirm()
    expect(linkUpstream).toHaveBeenCalledOnce()
    state.review()
    await state.confirm()
    expect(linkUpstream).toHaveBeenLastCalledWith({
      expected: '新工作树', remote: 'team', remoteBranch: view.remoteBranch, token: '新预览',
    })
  })

  it('原项目写入中切换项目，迟到的拒绝不污染新标签，也不会解锁后自动再次写入', async () => {
    /** 切换后新项目暂时具有同样的工作树和分支，仍需按项目隔离。 */
    const { state, project, linkUpstream, restoreFocus } = setup()
    await review(state)
    /** 在第二个项目激活后才返回原项目的错误。 */
    const operation = pending<void>()
    linkUpstream.mockReturnValueOnce(operation.promise)
    /** 保留原工作台未完成的写入。 */
    const writing = state.confirm()
    project.value = '乙'
    state.open('team')
    state.restoreFocus()
    expect(state.applying.value).toBe(true)
    expect(state.opened.value).toBe(false)
    operation.reject('原项目错误')
    await writing
    expect(state.problem.value).toBe('')
    expect(restoreFocus).not.toHaveBeenCalled()
    await review(state)
    expect(ipc).toHaveBeenLastCalledWith('git_upstream_preview', expect.objectContaining({ projectId: '乙' }))
    expect(linkUpstream).toHaveBeenCalledOnce()
  })
})
