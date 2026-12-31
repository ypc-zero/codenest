import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, reactive } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { changeGitTag, tagProblem } from '@/lib/gitTags'
import { manageGitBranch, resourcePreferences, saveResourcePreferences } from '@/lib/gitBranches'
import { switchGitBranch, type BranchRequest, type RemoteBranch } from '@/lib/gitBranches'
import { fullRef, handleResourceKey, resourceClicks, useGitResourceTree, type ResourceProps } from './useGitResourceTree'

// 仅模拟桌面边界，保留实际命令参数、顶栏确认与资源栏选择逻辑。
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: () => true }))
vi.mock('@/lib/git', () => ({ previewGit: false }))

/** 故意将当前路径和同级路径交错排列。 */
const current = { name: 'feat/main', oid: 'a'.repeat(40), worktreePath: 'A' }
const target = { name: 'feat/中文', oid: 'b'.repeat(40), worktreePath: null }
const occupied = { name: 'fix/x', oid: 'c'.repeat(40), worktreePath: '其他工作树' }
const locals = { branches: [occupied, target, current], blockedReason: null }
/** 跟踪分支与远端名称、提交均不同，不能按同名推断。 */
const remote: RemoteBranch = {
  remote: 'origin', name: 'origin/dev', branch: 'dev', oid: 'd'.repeat(40), tracking: [target],
}

/** 每个样本独立管理组件生命周期与模拟存储。 */
let scope = effectScope()
beforeEach(() => {
  scope = effectScope()
  const store = new Map<string, string>()
  vi.stubGlobal('localStorage', { getItem: store.get.bind(store), setItem: store.set.bind(store) })
  vi.mocked(invoke).mockReset().mockImplementation(async command =>
    command === 'git_local_branches' ? locals : command === 'git_remote_branches' ? [remote] : null)
})
afterEach(() => { scope.stop(); vi.unstubAllGlobals() })

it('仅在整理成功后迁移当前仓库本地收藏，保留其他仓库与远端', async () => {
  for (const root of ['A', 'B']) {
    const prefs = resourcePreferences(root)
    prefs.stars.add('refs/heads/old').add('refs/remotes/origin/old')
    saveResourcePreferences(prefs)
  }
  const base = { name: 'old', oid: target.oid, expected: 'token' }
  await manageGitBranch('id', 'A', { ...base, action: 'rename', newName: 'new' })
  expect(resourcePreferences('B').stars.has('refs/heads/old')).toBe(true)
  const remove = { ...base, name: 'new', action: 'delete' as const, newName: null }
  vi.mocked(invoke).mockResolvedValueOnce('需要复核').mockRejectedValueOnce(new Error('过期'))
  await manageGitBranch('id', 'A', remove)
  await expect(manageGitBranch('id', 'A', remove)).rejects.toThrow('过期')
  expect([...resourcePreferences('A').stars]).toEqual(['refs/remotes/origin/old', 'refs/heads/new'])
  await manageGitBranch('id', 'A', remove)
  expect([...resourcePreferences('A').stars]).toEqual(['refs/remotes/origin/old'])
})

/** 等待模拟 IPC 的异步结果以及 Vue 的关联更新。 */
async function settle() {
  await new Promise(resolve => setTimeout(resolve, 0))
}

/** 工作台只负责接收明确确认后的请求。 */
async function setup() {
  const write = vi.fn(async (request: BranchRequest) => { await switchGitBranch('P', request) })
  const props = reactive<ResourceProps>({
    repo: { root: 'A', branch: current.name, headState: 'branch', changes: [], writeToken: 'token' },
    projectId: 'P', revision: 1, busy: false, browsing: '', overlay: false, switchBranch: write,
  })
  const tree = scope.run(() => useGitResourceTree(props))!
  await settle()
  const group = (key: string) => tree.sections.value.find(section => section.key === key)
  return { tree, props, write, group }
}

describe('Git 资源树', () => {
  it('只在展开或搜索时加载工作树，切仓后的迟到结果不能覆盖新列表', async () => {
    const { tree, props } = await setup()
    expect(invoke).not.toHaveBeenCalledWith('git_worktrees', expect.anything())
    let finish!: (rows: unknown[]) => void
    const pending = new Promise<unknown[]>(resolve => { finish = resolve })
    const entry = { path: 'D:/新目录', branch: 'feature/new', oid: target.oid, token: 'v',
      current: false, main: false, bare: false, locked: true, reason: '外接盘', available: true, prunable: false }
    vi.mocked(invoke).mockImplementation(async command => command === 'git_worktrees'
      ? props.projectId === 'P' ? pending : [entry] : command === 'git_local_branches' ? locals : [])
    tree.toggle('worktrees', false)
    await nextTick()
    props.projectId = '其他项目'
    await settle()
    finish([])
    for (const keyword of ['外接盘', 'feature', '新目录']) {
      tree.search.value = keyword
      await settle()
      expect(tree.treeRows.value).toEqual([entry])
    }
    expect(vi.mocked(invoke).mock.calls.filter(([name]) => name === 'git_worktrees')).toHaveLength(2)
  })

  it('按需加载标签，搜索不重复读取，外部刷新后丢弃迟到的标签', async () => {
    const { tree, props } = await setup()
    props.remotes = ['backup', 'origin']
    expect(invoke).not.toHaveBeenCalledWith('git_tags', expect.anything())
    let finish!: (rows: unknown[]) => void
    const slow = new Promise<unknown[]>(resolve => { finish = resolve })
    const tag = { name: 'backup/中文', commit: current.oid, oid: target.oid, annotated: true }
    vi.mocked(invoke).mockImplementation(async command =>
      command === 'git_tags' ? (props.revision === 1 ? slow : [tag]) : command === 'git_local_branches' ? locals : [])
    tree.search.value = 'back'
    await settle()
    props.revision++
    await settle()
    finish([])
    tree.search.value = 'backup'
    await settle()
    expect(tree.tagRows.value).toEqual([tag])
    expect(tree.configRows.value).toEqual(['backup'])
    expect(vi.mocked(invoke).mock.calls.filter(([name]) => name === 'git_tags')).toHaveLength(2)
    tree.search.value = ''
    await settle()
    expect(tree.tagsOpen.value).toBe(false)
  })

  it('删除附注标签必须传原始对象，拒绝不完整的创建和未知操作', async () => {
    const request = { name: '版本/一', expected: 'v', oid: target.oid, action: 'delete' as const }
    await changeGitTag('P', request)
    expect(invoke).toHaveBeenCalledWith('git_delete_tag', { projectId: 'P', name: request.name, expected: 'v', oid: target.oid })
    await expect(changeGitTag('P', { ...request, action: 'create', oid: 'abc' })).rejects.toThrow()
    await expect(changeGitTag('P', { ...request, action: undefined as never })).rejects.toThrow()
    expect(invoke).toHaveBeenCalledTimes(1)
    for (const invalid of ['..', '.x', 'v /a', 'v//x', 'v.lock', '-f', 'x[', 'x\\y']) expect(tagProblem(invalid)).toBeTruthy()
    expect(tagProblem('发布/v1.0')).toBe('')
  })

  it('仅收藏远端且折叠时，重开仍有展开入口，点击前不读取远端', async () => {
    const first = await setup()
    first.tree.toggle('refs/remotes/origin/dev')
    first.tree.toggle('stars', true)
    await settle()
    vi.mocked(invoke).mockClear()
    const reopened = await setup()
    expect(reopened.group('stars')?.open).toBe(false)
    expect(invoke).not.toHaveBeenCalledWith('git_remote_branches', expect.anything())
    reopened.tree.toggle('stars', false)
    await settle()
    expect(reopened.group('stars')?.rows[0].key).toBe('refs/remotes/origin/dev')
  })

  it('窄窗单击等待双击，第二击取消浏览，键盘立即浏览', () => {
    vi.useFakeTimers()
    try {
      const show = vi.fn()
      const { browse, clearPending } = resourceClicks(show)
      browse('A', { detail: 1 } as MouseEvent)
      vi.advanceTimersByTime(400)
      clearPending()
      browse('A', { detail: 2 } as MouseEvent)
      vi.runAllTimers()
      expect(show).not.toHaveBeenCalled()
      browse('B', { detail: 1 } as MouseEvent)
      vi.runAllTimers()
      expect(show).toHaveBeenCalledWith('B')
      browse('', { detail: 0 } as MouseEvent)
      expect(show).toHaveBeenLastCalledWith('')
    } finally { vi.useRealTimers() }
  })

  it('输入法保留回车，Esc 优先关闭菜单，下一次交给外层', () => {
    const dismiss = vi.fn()
    const event = { key: 'Enter', isComposing: true, stopPropagation: vi.fn(), preventDefault: vi.fn() }
    expect(handleResourceKey(event as unknown as KeyboardEvent, true, dismiss)).toBe(true)
    expect(event.preventDefault).not.toHaveBeenCalled()
    const escape = { ...event, key: 'Escape', isComposing: false } as unknown as KeyboardEvent
    expect(handleResourceKey(escape, true, dismiss)).toBe(true)
    expect(handleResourceKey(escape, false, dismiss)).toBe(false)
    expect(dismiss).toHaveBeenCalledTimes(1)
  })

  it('当前路径置顶，按完整路径搜索后恢复仓库的折叠与收藏', async () => {
    const { tree, props, group } = await setup()
    expect(invoke).toHaveBeenCalledTimes(1)
    expect(group('remote')?.items).toBeUndefined()
    expect(group('local')?.rows.map(row => row.label)).toEqual(['feat', 'main', '中文', 'fix'])
    tree.toggle('local/feat', true)
    tree.toggle(fullRef(target))
    tree.search.value = 'feat/中文'
    await settle()
    expect(group('local')?.rows.map(row => row.label)).toEqual(['feat', '中文'])
    expect(invoke).toHaveBeenCalledWith('git_remote_branches', { projectId: 'P', expected: 'token' })
    tree.search.value = ''
    expect(group('local')?.rows.map(row => row.label)).toEqual(['feat', 'fix'])
    props.repo.root = 'B'
    await settle()
    expect(group('stars')).toBeUndefined()
    props.repo.root = 'A'
    await settle()
    expect(group('stars')?.items).toEqual([target])
    expect(group('local')?.rows[0].open).toBe(false)
  })

  it('切换已有跟踪分支保留两端提交，重复确认无效', async () => {
    const { tree, write, group } = await setup()
    tree.toggle('remote', false)
    await settle()
    tree.activate(group('remote')!.items![0])
    expect(write).not.toHaveBeenCalled()
    expect(tree.local.choice.value).toEqual(target)
    const done = tree.local.confirm()
    tree.local.confirm()
    await done
    expect(write).toHaveBeenCalledTimes(1)
    expect(invoke).toHaveBeenCalledWith('git_switch_tracking_branch', {
      projectId: 'P', expected: 'token', name: target.name, targetOid: target.oid, create: false,
      remoteRef: fullRef(remote), remoteOid: remote.oid,
    })
  })

  it('没有上游关系时同名仍需改名，明确新建时本地目标为空', async () => {
    const { tree } = await setup()
    tree.activate({ ...remote, tracking: [], branch: target.name, name: 'origin/' + target.name })
    expect(tree.local.canConfirm.value).toBe(false)
    tree.local.newName.value = 'other'
    await tree.local.confirm()
    expect(invoke).toHaveBeenCalledWith('git_switch_tracking_branch', {
      projectId: 'P', expected: 'token', name: 'other', targetOid: null, create: true,
      remoteRef: 'refs/remotes/origin/' + target.name, remoteOid: remote.oid,
    })
  })

  it('当前、占用、目标变化和多跟踪均不自动选择，取消与刷新撤销确认', async () => {
    const { tree, props, write } = await setup()
    for (const tracking of [[current], [occupied], [{ ...target, oid: 'changed' }], [target, occupied]]) {
      tree.activate({ ...remote, tracking })
      expect(tree.local.choice.value).toBeNull()
    }
    tree.activate(remote)
    tree.dismiss()
    tree.local.confirm()
    tree.activate(remote)
    props.revision++
    await nextTick()
    tree.local.confirm()
    expect(write).not.toHaveBeenCalled()
  })

  it('切仓后丢弃同令牌下旧远端响应', async () => {
    const { tree, props, group } = await setup()
    let resolve!: (items: RemoteBranch[]) => void
    vi.mocked(invoke).mockReturnValueOnce(new Promise(done => { resolve = done }))
    tree.toggle('remote', false)
    await nextTick()
    props.projectId = 'Q'
    await settle()
    resolve([])
    await settle()
    expect(group('remote')?.items).toEqual([remote])
  })

  it('不完整的远端请求不能降级成本地写入', async () => {
    await expect(switchGitBranch('P', {
      expected: 'token', create: true, name: 'dev', targetOid: null, remoteRef: fullRef(remote),
    })).rejects.toThrow('不完整')
    expect(invoke).not.toHaveBeenCalled()
  })
})
