import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { GitChange, GitDiff, GitRepository } from '@/lib/git'
import type { DiscardReview } from '@/lib/gitDiscard'
import type { PartialPreview } from '@/lib/gitPartial'
import { discardHistoryKey } from '@/lib/gitDiscardHistory'
import { useGitWorkbench } from './useGitWorkbench'

/** 真实组合函数、写锁及 IPC 打包配合隔离的内存仓库运行。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))
/** 同一文件有已暂存变化，另一个文件用于测试独立还原。 */
const first: GitChange = { path: '甲.txt', status: 'M', layer: 'unstaged', originalPath: null }
const second: GitChange = { ...first, path: '乙.txt' }
const staged: GitChange = { ...first, layer: 'staged' }
const repo: GitRepository = { root: '隔离工作树', branch: 'main', headState: 'branch', writeToken: '列表',
  changes: [first, second, staged] }
/** 文件头、上下文、换行标记都不能进入选区。 */
const diff: GitDiff = { kind: 'patch', content: '--- a\n+++ b\n@@ -1,2 +1,2 @@\n-旧\n+新\n 同\n@@ -12 +12 @@\n-甲\n\\ No newline at end of file\n+乙\n' }
const partial: PartialPreview = { token: '文件', diff, hunks: [{ header: 2, start: 3, end: 6 }, { header: 6, start: 7, end: 10 }] }
/** 反向结果必须直接来自核对命令，不能展示原差异的选中行替代它。 */
const checked: DiscardReview = { root: repo.root, path: first.path, restore: false, ticket: '一次', key: '备份甲',
  backup: '隔离目录/甲', beforeSize: 13, afterSize: 8, diff: { kind: 'patch', content: '@@ -1 +1 @@\n-新\n+旧' } }
const other = { ...checked, path: second.path, key: '备份乙', backup: '隔离目录/乙', ticket: '二次' }
/** 模拟前台可见性、磁盘状态、存储和命令结果，均不接触真实项目。 */
const visible = ref(true)
const storage = new Map<string, string>()
const review = vi.fn<() => Promise<DiscardReview>>()
const apply = vi.fn<() => Promise<Pick<DiscardReview, 'key' | 'backup' | 'restore'>>>()
let snapshot: GitRepository
let view: ReturnType<typeof useGitWorkbench>

/** 只返回约定的三个回执字段，真实路径需要从已核对的请求取得。 */
function receipt({ key, backup, restore }: DiscardReview) {
  return { key, backup, restore }
}

/** 通过工作台的正式入口选中一个块和另一个块的一行。 */
async function inspect(all = false) {
  await view.fineStage.start()
  if (all) view.fineStage.toggleAll()
  else {
    view.fineStage.toggle(9)
    view.fineStage.toggle(2)
  }
  await view.discard.inspect()
  expect(view.discard.review.value).toBeDefined()
  return view.discard.review.value!
}

beforeEach(async () => {
  vi.resetAllMocks()
  storage.clear()
  vi.stubGlobal('localStorage', {
    getItem: (name: string) => storage.get(name) ?? null,
    setItem: (name: string, text: string) => storage.set(name, text),
    removeItem: (name: string) => storage.delete(name),
  })
  visible.value = true
  snapshot = repo
  review.mockImplementation(async () => ({ ...checked }))
  apply.mockResolvedValue(receipt(checked))
  vi.mocked(invoke).mockImplementation(async command => {
    switch (command) {
      case 'git_repository': return snapshot
      case 'git_file_diff': return diff
      case 'git_partial_preview': return partial
      case 'git_set_staged': return
      case 'git_discard_review': return review()
      case 'git_discard_apply': return apply()
      default: throw new Error('未预期的命令 ' + command)
    }
  })
  view = useGitWorkbench(() => visible.value)
  await view.open('项目')
  await view.select(first)
})
afterEach(() => {
  view.dispose()
  vi.unstubAllGlobals()
})

describe('工作区安全丢弃', () => {
  it.each([false, true])('全选 %s 使用完整预览的增删坐标，互斥执行一次并保留草稿及暂存层', async all => {
    view.message.value = '待提交说明'
    const peer = useGitWorkbench()
    try {
      await peer.open('同树项目')
      const result = await inspect(all)
      expect(view.fineStage.allSelected.value).toBe(all)
      expect(result.diff).toEqual(checked.diff)
      expect(apply).not.toHaveBeenCalled()
      const ranges = [{ start: 3, end: 5 }, ...(all ? [{ start: 7, end: 8 }] : []), { start: 9, end: 10 }]
      const request = { expected: '列表', token: '文件', path: first.path, restoreKey: null, ranges }
      expect(invoke).toHaveBeenCalledWith('git_partial_preview', { projectId: '项目', expected: '列表', path: first.path, layer: 'unstaged' })
      expect(invoke).toHaveBeenCalledWith('git_discard_review', { projectId: '项目', request })
      snapshot = { ...repo, changes: [staged], writeToken: '新列表' }
      const pending = view.confirmDiscard(result)
      expect(peer.peerWriting.value).toBe(true)
      await peer.toggleStaged(first)
      await view.confirmDiscard(result)
      await pending
      expect(invoke).toHaveBeenCalledWith('git_discard_apply', { projectId: '项目', request, ticket: '一次' })
      expect(apply).toHaveBeenCalledOnce()
      expect(invoke).not.toHaveBeenCalledWith('git_set_staged', expect.anything())
      expect(view.message.value).toBe('待提交说明')
      expect(view.repository.value?.changes).toEqual([staged])
      expect(view.discard.backups.value[0].backup).toBe(checked.backup)
      expect(view.fineStage.selection.value).toBeUndefined()
    } finally {
      peer.dispose()
    }
  })

  it.each(['取消', '失焦', '切仓', '重读', '改选', '换层', '隐藏', '同树写入'])('%s 使旧票据失效，重新预览也不能复用', async reason => {
    const old = await inspect()
    if (reason === '取消') {
      view.discard.cancel()
      expect(view.fineStage.selection.value?.selected).toEqual(new Set([3, 4, 9]))
      await view.discard.inspect()
      expect(view.discard.review.value).not.toBe(old)
    }
    if (reason === '失焦') view.fineStage.reset()
    if (reason === '切仓') await view.open('另一项目')
    if (reason === '重读') await view.synchronize()
    if (reason === '改选') view.fineStage.toggle(3)
    if (reason === '换层') await view.select(staged)
    if (reason === '隐藏') visible.value = false
    if (reason === '同树写入') {
      const peer = useGitWorkbench()
      await peer.open('另一项目')
      await peer.toggleStaged(first)
      peer.dispose()
    }
    expect(await view.confirmDiscard(old)).toBe(false)
    expect(apply).not.toHaveBeenCalled()
  })

  it('预览途中拒绝重入，取消后较早响应不覆盖后来预览；暂存方向和空选区不能丢弃', async () => {
    await view.select(staged)
    await view.fineStage.start()
    view.fineStage.toggle(2)
    await view.discard.inspect()
    await view.select(first)
    await view.fineStage.start()
    view.fineStage.toggleAll()
    view.fineStage.toggleAll()
    await view.discard.inspect()
    expect(review).not.toHaveBeenCalled()
    view.fineStage.toggle(2)
    let finish!: (value: DiscardReview) => void
    review.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    const pending = view.discard.inspect()
    await view.discard.inspect()
    expect(review).toHaveBeenCalledOnce()
    view.discard.cancel()
    await view.discard.inspect()
    finish({ ...checked, ticket: '已过期' })
    await pending
    expect(view.discard.review.value?.ticket).toBe('一次')
    expect(apply).not.toHaveBeenCalled()
  })

  it('拒绝写入后读回真实状态，不记录失败回执或回退到精细暂存、整文件操作', async () => {
    apply.mockRejectedValueOnce('工作树已变化')
    const result = await inspect()
    await view.confirmDiscard(result)
    await view.confirmDiscard(result)
    expect(view.feedback.value?.text).toContain('工作树已变化')
    expect(view.feedback.value?.error).toBe(true)
    expect(apply).toHaveBeenCalledOnce()
    expect(storage.size).toBe(0)
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual([
      'git_repository', 'git_file_diff', 'git_partial_preview', 'git_discard_review', 'git_discard_apply', 'git_repository', 'git_file_diff',
    ])
  })
})

describe('备份还原与异常恢复', () => {
  it('干净工作树重启后可按任意文件顺序逐个核对，复用当时列表版本，回执一致才移除对应记录', async () => {
    await view.confirmDiscard(await inspect(true))
    await view.select(second)
    review.mockResolvedValueOnce(other)
    apply.mockResolvedValueOnce(receipt(other))
    const pending = await inspect(true)
    snapshot = { ...repo, changes: [], writeToken: '干净' }
    await view.confirmDiscard(pending)
    view.dispose()
    view = useGitWorkbench()
    await view.open('项目')
    expect(view.selected.value).toBeNull()
    expect(view.discard.backups.value.map(entry => entry.path)).toEqual([second.path, first.path])
    for (const source of [checked, other]) {
      const entry = view.discard.backups.value.find(item => item.path === source.path)!
      const restoring = { ...source, restore: true, ticket: '还原' }
      review.mockResolvedValueOnce(restoring)
      apply.mockResolvedValueOnce(receipt(restoring))
      await view.discard.inspect(entry)
      const request = { expected: snapshot.writeToken, path: source.path, token: '', ranges: [], restoreKey: source.key }
      expect(invoke).toHaveBeenCalledWith('git_discard_review', { projectId: '项目', request })
      snapshot = { ...repo, changes: [first], writeToken: '已还原甲' }
      expect(await view.confirmDiscard(view.discard.review.value!)).toBe(true)
      expect(invoke).toHaveBeenCalledWith('git_discard_apply', { projectId: '项目', request, ticket: '还原' })
      expect(view.discard.backups.value.some(item => item.key === entry.key)).toBe(false)
    }
    expect(storage.size).toBe(0)
  })

  it('还原预览拒绝、实际写入拒绝或不一致的回执均保留原路径，禁止重复确认', async () => {
    await view.confirmDiscard(await inspect())
    const original = view.discard.backups.value[0]
    review.mockRejectedValueOnce('文件已变化')
    await view.discard.inspect(original)
    expect(view.discard.error.value).toContain(checked.backup)
    expect(view.discard.review.value).toBeUndefined()
    const restore = { ...checked, restore: true }
    review.mockImplementation(async () => ({ ...restore }))
    apply.mockRejectedValueOnce('还原失败')
      .mockResolvedValueOnce({ ...receipt(restore), key: '另一键' })
      .mockResolvedValueOnce({ ...receipt(restore), backup: '另一原件' })
      .mockResolvedValueOnce(receipt(checked))
    for (let index = 0; index < 4; index++) {
      await view.discard.inspect(view.discard.backups.value[0])
      const checkedRestore = view.discard.review.value!
      expect(await view.confirmDiscard(checkedRestore)).toBe(false)
      await view.confirmDiscard(checkedRestore)
      expect(view.feedback.value?.text).toContain(original.backup)
      expect(view.discard.backups.value).toEqual([original])
    }
    expect(apply).toHaveBeenCalledTimes(5)
  })

  it('执行中切仓只记录原项目，存储不足时说明路径并在会话中保留还原入口', async () => {
    let finish!: (value: ReturnType<typeof receipt>) => void
    apply.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    const pending = view.confirmDiscard(await inspect())
    await Promise.resolve()
    await view.open('另一项目')
    localStorage.setItem = () => { throw new Error('空间不足') }
    finish(receipt(checked))
    await pending
    expect(view.discard.backups.value).toEqual([])
    expect(view.feedback.value).toBeNull()
    await view.open('项目')
    expect(view.feedback.value?.warning).toBe(true)
    expect(view.feedback.value?.text).toContain(checked.backup)
    expect(view.feedback.value?.text).toContain('无法保存')
    expect(view.discard.backups.value[0].path).toBe(first.path)
    expect(storage.has(discardHistoryKey('项目', repo.root))).toBe(false)
  })
})
