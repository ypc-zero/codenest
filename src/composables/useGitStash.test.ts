import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { GitChange, GitRepository } from '@/lib/git'
import { loadStashes, writeStash, type StashEntry, type StashTarget } from '@/lib/gitStash'
import { useGitStash } from './useGitStash'

/** 仅模拟桌面边界，核对真实调用参数、异步返回与确认消费。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: () => true }))
vi.mock('@/lib/git', () => ({ previewGit: false }))
const row: GitChange = { path: '新文件', originalPath: '旧文件', status: 'R', layer: 'staged' }
const other: GitChange = { path: '新文件', originalPath: null, status: 'M', layer: 'unstaged' }
const extra: GitChange = { path: '未跟踪', originalPath: null, status: '?', layer: 'untracked' }
const entry: StashEntry = { token: 'stack', index: 3, oid: 'a'.repeat(40), subject: '说明', date: '2026-12-31' }
let scope = effectScope()
beforeEach(() => {
  scope = effectScope()
  vi.mocked(invoke).mockReset()
})
afterEach(() => scope.stop())

/** 每个弹窗只接受当前工作树的一次性选择。 */
function mount(target: StashTarget, changes: GitChange[] = []) {
  const repo: GitRepository = { root: 'D:/项目', branch: 'main', headState: 'branch', writeToken: 'work', changes }
  return scope.run(() => useGitStash('p', repo, target))!
}

describe('搁置确认', () => {
  it('重命名两端都显示，保存按原选区去重且未跟踪需手动勾选', async () => {
    const view = mount({ kind: 'save' }, [row, other, extra])
    expect(view.paths.value).toEqual(['新文件'])
    expect(view.choices[0].layers.size).toBe(2)
    vi.mocked(invoke).mockResolvedValueOnce({ token: 'proof', paths: ['新文件', '旧文件'] })
    await view.inspect()
    expect(view.reviewPaths.value).toEqual(['新文件', '旧文件'])
    const request = view.consume()!
    expect(view.consume()).toBeUndefined()
    await writeStash('p', request)
    expect(invoke).toHaveBeenLastCalledWith('git_stash_save', { projectId: 'p', expected: 'work', token: 'proof', paths: ['新文件'], message: '' })
  })

  it('空选区不能降级成全量，损坏的列表也不能写入', async () => {
    const view = mount({ kind: 'save' }, [extra])
    await view.inspect()
    expect(view.consume()).toBeUndefined()
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockResolvedValueOnce({ token: 'v', entries: [{ ...entry, oid: 'abc' }] })
    await expect(loadStashes('p', 'work')).rejects.toThrow()
  })

  it('旧补丁不会覆盖后选中的层；应用后删除只发一次请求，保留原始序号', async () => {
    let finish!: (value: unknown) => void
    vi.mocked(invoke).mockResolvedValueOnce([row, other]).mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
      .mockResolvedValueOnce({ kind: 'patch', content: '修改' })
    const view = mount({ kind: 'view', entry })
    await vi.waitFor(() => expect(view.selected.value).toBe(row))
    await view.select(other)
    finish({ kind: 'patch', content: '暂存' })
    await Promise.resolve()
    expect(view.diff.value?.content).toBe('修改')
    view.restoreIndex.value = true
    view.review('pop')
    view.review('drop')
    await writeStash('p', view.consume()!)
    expect(invoke).toHaveBeenLastCalledWith('git_stash_apply', { projectId: 'p', expected: 'work',
      source: { token: 'stack', index: 3, oid: entry.oid }, dropAfter: true, restoreIndex: true })
  })

  it('有其他改动时无法应用，单独删除仍有独立确认', async () => {
    vi.mocked(invoke).mockResolvedValueOnce([])
    const view = mount({ kind: 'view', entry }, [other])
    await vi.waitFor(() => expect(view.loading.value).toBe(false))
    view.review('apply')
    expect(view.consume()).toBeUndefined()
    view.review('drop')
    expect(view.consume()?.action).toBe('drop')
  })

  it('失去会话后迟到的预检不能生成确认，冲突暂存不使用普通暂存命令', async () => {
    vi.mocked(invoke).mockResolvedValue({ token: 'conflict', binary: false, deleted: true })
    const view = mount({ kind: 'resolve', path: '文件' })
    await vi.waitFor(() => expect(view.resolution.value?.deleted).toBe(true))
    await writeStash('p', view.consume()!)
    expect(invoke).toHaveBeenLastCalledWith('git_stash_resolve', { projectId: 'p', expected: 'work', token: 'conflict', path: '文件' })
    const old = mount({ kind: 'resolve', path: '旧' })
    scope.stop()
    await Promise.resolve()
    expect(old.consume()).toBeUndefined()
  })
})
