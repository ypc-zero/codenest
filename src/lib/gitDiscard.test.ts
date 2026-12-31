import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { applyGitDiscard, reviewGitDiscard, type DiscardRequest, type DiscardReview } from './gitDiscard'
import { discardHistory, discardHistoryKey, recordDiscard } from './gitDiscardHistory'

/** 桌面端和存储都在隔离样本中模拟，测试不会接触用户工作树或真实 WebView。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))

/** 预览以当前磁盘内容为起点，保留空目标文件的字节数。 */
const review: DiscardReview = { root: '样本', path: '文档', key: '键', backup: '管理目录/备份', ticket: '票据',
  restore: false, beforeSize: 1, afterSize: 0, diff: { kind: 'patch', content: '@@ -1 +0,0 @@\n-x' } }
/** 丢弃时显式传 null，避免方向依赖 IPC 缺省值。 */
const request: DiscardRequest = { path: review.path, expected: '列表', token: '文件', ranges: [{ start: 1, end: 2 }], restoreKey: null }
/** 用内存表模拟重启后可以读取的键值，不依赖运行环境的存储。 */
const disk = new Map<string, string>()

beforeEach(() => {
  vi.resetAllMocks()
  disk.clear()
  vi.stubGlobal('localStorage', {
    getItem: (name: string) => disk.get(name) ?? null,
    setItem: (name: string, data: string) => disk.set(name, data),
    removeItem: (name: string) => disk.delete(name),
  })
})
afterEach(() => vi.unstubAllGlobals())

describe('安全丢弃的 IPC 边界', () => {
  it('两次只传嵌套白名单字段，只有写入带外层票据', async () => {
    const extra = { ...request, layer: 'unstaged', ...review, ranges: [{ ...request.ranges[0], text: '正文' }] }
    vi.mocked(invoke).mockResolvedValue(review)
    const checked = await reviewGitDiscard('项目', extra, review.root)
    await applyGitDiscard('项目', extra, checked)
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_discard_review', { projectId: '项目', request }],
      ['git_discard_apply', { projectId: '项目', request, ticket: '票据' }],
    ])
  })

  it('拒绝方向混用、空选区与交叠范围，绝不改用其他命令', async () => {
    for (const invalid of [{ token: '' }, { ranges: [] }, { ranges: [...request.ranges, ...request.ranges] },
      { restoreKey: '键' }, { restoreKey: ' ', token: '', ranges: [] }, { restoreKey: undefined }]) {
      // 特意模拟来自旧调用方、缺少显式 restoreKey 的运行时对象。
      await expect(reviewGitDiscard('项目', { ...request, ...invalid } as DiscardRequest, review.root)).rejects.toThrow()
    }
    expect(invoke).not.toHaveBeenCalled()
  })

  it('预览核对路径、方向、完整补丁及票据，还原还需原始备份键和路径匹配', async () => {
    for (const invalid of [{ root: '别处' }, { path: '别处' }, { restore: true }, { ticket: '' }, { backup: '' },
      { key: '' }, { afterSize: -1 }, { diff: { kind: 'large' } }, { diff: { kind: 'patch', content: '--- a\n+++ b' } }]) {
      vi.mocked(invoke).mockResolvedValueOnce({ ...review, ...invalid })
      await expect(reviewGitDiscard('项目', request, review.root)).rejects.toThrow('无法核实')
    }
    for (const invalid of [{ key: '别的键' }, { backup: '另一份原件' }]) {
      vi.mocked(invoke).mockResolvedValueOnce({ ...review, restore: true, ...invalid })
      await expect(reviewGitDiscard('项目', { ...request, token: '', ranges: [], restoreKey: review.key },
        review.root, review)).rejects.toThrow('无法核实')
    }
  })
})

describe('隔离的丢弃回执', () => {
  it('只持久化最近八份成功记录的三个字段，不跨项目或根目录；相同文件可逐次还原', () => {
    const name = discardHistoryKey('甲', review.root)
    for (let index = 0; index < 9; index++) recordDiscard(name, { ...review, key: String(index) }, false)
    const entries = discardHistory(name)
    expect(entries.map(entry => entry.key)).toEqual(['8', '7', '6', '5', '4', '3', '2', '1'])
    expect(entries[0]).toEqual({ path: review.path, key: '8', backup: review.backup })
    expect(disk.get(name)).toBe(JSON.stringify(entries))
    expect(discardHistory(discardHistoryKey('乙', review.root))).toEqual([])
    expect(discardHistory(discardHistoryKey('甲', '另一工作树'))).toEqual([])
    recordDiscard(name, { ...entries[0], backup: '另一份备份' }, true)
    expect(discardHistory(name)).toEqual(entries)
    recordDiscard(name, entries[0], true)
    expect(discardHistory(name)).toEqual(entries.slice(1))
  })

  it('忽略损坏、重复或包含额外字段的缓存内容', () => {
    const name = discardHistoryKey('乙', review.root)
    disk.set(name, '异常 JSON')
    expect(discardHistory(name)).toEqual([])
    disk.set(name, JSON.stringify([null, {}, { ...review, path: 2 }, review, review]))
    expect(discardHistory(name)).toEqual([{ path: review.path, key: review.key, backup: review.backup }])
  })

  it('读取暂时失败时不覆盖旧记录，恢复后能逐个还原键相同的不同文件', () => {
    const name = discardHistoryKey('暂时不可读', review.root)
    const another = { path: '另一个文件', key: review.key, backup: '另一原件' }
    expect(recordDiscard(name, review, false)).toBe(true)
    const read = localStorage.getItem
    localStorage.getItem = () => { throw new Error('读取被拒绝') }
    expect(recordDiscard(name, another, false)).toBe(false)
    expect(discardHistory(name)).toEqual([another])
    expect(disk.get(name)).not.toContain(another.path)
    localStorage.getItem = read
    expect(discardHistory(name).map(item => item.path)).toEqual([another.path, review.path])
    expect(recordDiscard(name, another, true)).toBe(true)
    expect(discardHistory(name).map(item => item.path)).toEqual([review.path])
    const remove = localStorage.removeItem
    localStorage.removeItem = () => { throw new Error('移除被拒绝') }
    expect(recordDiscard(name, review, true)).toBe(false)
    expect(discardHistory(name)).toEqual([])
    localStorage.removeItem = remove
    expect(recordDiscard(name, another, false)).toBe(true)
    expect(discardHistory(name)).toEqual([another])
  })
})
