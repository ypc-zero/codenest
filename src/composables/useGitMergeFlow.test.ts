import { beforeEach, describe, expect, it, vi } from 'vitest'
import { shallowRef } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import { openGitFile, type GitRepository } from '@/lib/git'
import { useGitWorkbench } from './useGitWorkbench'
import { sideLabel, useGitMergeFlow, type MergeFlow, type MergeWriter } from './useGitMergeFlow'

/** 只在内存中模拟命令边界，不访问仓库、进程或真实编辑器。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: () => true }))
/** 所有调用都按顺序明确指定返回值，额外调用可从次数断言发现。 */
const ipc = vi.mocked(invoke)
/** 两种独立回执可共享提交身份，但不可共享票据或应用参数。 */
const parents = { head: '当前提交', target: '合入提交' }
/** 模拟含删除、冲突标记和部分暂存的混合状态。 */
function sample(): MergeFlow {
  return {
    ...parents, token: '现场', ours: 'main', theirs: 'topic', blocked: null,
    files: [
      { path: '甲 文件', state: 'markers', markers: 2, selectable: true, ours: true, theirs: true, note: null },
      { path: '目录/乙', state: 'manual', markers: 0, selectable: true, ours: false, theirs: true, note: null },
      { path: '丙', state: 'ready', markers: 0, selectable: true, ours: true, theirs: true, note: null },
      { path: '丁', state: 'staged', markers: 0, selectable: false, ours: true, theirs: true, note: null },
    ],
  }
}

/** 每个测试独立绑定原始仓库引用，模拟工作台消费写入回调并记录结果。 */
async function setup(snapshot = sample()) {
  const repo: GitRepository = {
    root: '根', branch: 'main', headState: 'branch', changes: [], writeToken: '版本', mergeState: { phase: 'conflicted' },
  }
  const context = shallowRef<{ projectId: string; repo: GitRepository } | null>({ projectId: '项目', repo })
  const synchronize = vi.fn(async () => {})
  const write = vi.fn<MergeWriter>(async (_, __, run) => { await run(); return true })
  ipc.mockResolvedValueOnce(snapshot)
  const state = useGitMergeFlow(() => context.value, synchronize, write)
  await Promise.resolve()
  return { state, repo, context, write, synchronize }
}

describe('普通合并列表与独立确认', () => {
  beforeEach(() => { ipc.mockReset() })

  it('删除与保留均显示真实分支，可撤销，确认前不写；确认只消费一次原请求', async () => {
    const { state, repo, write } = await setup()
    const flow = state.flow.value!
    const [text, deletion, , staged] = flow.files
    expect(sideLabel(flow, deletion, 'ours')).toContain('删除文件 · 当前侧 main')
    expect(sideLabel(flow, deletion, 'theirs')).toContain('保留文件 · 合入侧 topic')
    state.choose(staged, 'ours')
    state.choose(text, 'theirs')
    await state.inspect(false)
    expect(ipc).toHaveBeenCalledTimes(1)
    state.choose(deletion, 'ours')
    expect(state.ready.value).toBe(true)
    state.choose(deletion)
    expect(state.ready.value).toBe(false)
    state.choose(deletion, 'theirs')
    const files = flow.files.map(({ path }) => ({ path, action: '核对', diff: { content: '' } }))
    ipc.mockResolvedValueOnce({ ...parents, ticket: '提交票', backup: '备份', files, tree: '树', message: '合并' })
    await state.inspect(false)
    const request = { expected: '版本', token: '现场', choices: [
      { path: text.path, side: 'theirs' }, { path: deletion.path, side: 'theirs' },
    ] }
    expect(ipc).toHaveBeenLastCalledWith('git_merge_review', { projectId: '项目', request })
    expect(write).not.toHaveBeenCalled()
    const item = state.confirmation.value!
    ipc.mockResolvedValueOnce('合并完成')
    await Promise.all([state.confirm(item), state.confirm(item)])
    expect(write).toHaveBeenCalledExactlyOnceWith(repo, false, expect.any(Function))
    expect(ipc).toHaveBeenLastCalledWith('git_merge_continue', { projectId: '项目', request, ticket: '提交票' })
  })

  it('不可靠路径不得选择；阻止继续时仍可单独中止，取消后旧票据不可用', async () => {
    const snapshot = sample()
    snapshot.files[0].selectable = false
    snapshot.blocked = '范围不明'
    const { state, write } = await setup(snapshot)
    state.choose(snapshot.files[0], 'ours')
    expect(state.choices.value.size).toBe(0)
    expect(state.ready.value).toBe(false)
    ipc.mockResolvedValueOnce({ ...parents, ticket: '已取消', files: ['甲'], backup: '原件' })
    await state.inspect(true)
    expect(ipc).toHaveBeenLastCalledWith('git_merge_abort_review', { projectId: '项目', expected: '版本' })
    const old = state.confirmation.value!
    state.cancel()
    ipc.mockResolvedValueOnce({ ...parents, ticket: '中止票', files: ['甲'], backup: '原件' })
    await state.inspect(true)
    await state.confirm(old)
    expect(write).not.toHaveBeenCalled()
    ipc.mockResolvedValueOnce('中止完成')
    await state.confirm(state.confirmation.value!)
    expect(ipc).toHaveBeenLastCalledWith('git_merge_abort_apply', { projectId: '项目', expected: '版本', ticket: '中止票' })
  })

  it('重新激活时保留同一现场选择，等长外部编辑改变现场令牌即撤销', async () => {
    const { state, context, repo } = await setup()
    state.choose(state.flow.value!.files[0], 'ours')
    for (const token of ['现场', '外部保存']) {
      context.value = null
      expect(state.ready.value).toBe(false)
      ipc.mockResolvedValueOnce({ ...sample(), token })
      context.value = { projectId: '项目', repo }
      await Promise.resolve()
      expect(state.choices.value.size).toBe(token === '现场' ? 1 : 0)
    }
    expect(state.warning.value).toContain('已撤销')
    state.choose(state.flow.value!.files[0], 'theirs')
    expect(state.warning.value).toBe('')
  })

  it('拒绝漏掉已经暂存路径的提交范围', async () => {
    const snapshot = sample()
    snapshot.files = snapshot.files.slice(2)
    const { state, write } = await setup(snapshot)
    const files = [{ path: '丙', action: '暂存', diff: { content: '' } }]
    ipc.mockResolvedValueOnce({ ...parents, ticket: '缺项', backup: '备份', files, tree: '树', message: '合并' })
    await state.inspect(false)
    expect(state.confirmation.value).toBeUndefined()
    expect(state.warning.value).toContain('不完整')
    expect(write).not.toHaveBeenCalled()
  })

  it('切仓后忽略旧核对的迟到结果，已暂存完的合并仍可继续', async () => {
    const { state, context, repo } = await setup()
    ipc.mockResolvedValueOnce({ ...parents, ticket: '过期', files: [], backup: '原件' })
    const pending = state.inspect(true)
    ipc.mockResolvedValueOnce({ ...sample(), files: [] })
    context.value = { projectId: '新项目', repo: { ...repo, mergeState: { phase: 'pendingCommit' } } }
    await pending
    expect(state.confirmation.value).toBeUndefined()
    expect(state.ready.value).toBe(true)
  })

  it('返回焦点即撤销已显示的回执，即使提交与现场令牌未变也须重新核对', async () => {
    const { state, context, write } = await setup()
    ipc.mockResolvedValueOnce({ ...parents, ticket: '旧票', files: [], backup: '原件' })
    await state.inspect(true)
    const previous = state.confirmation.value!
    const current = context.value
    context.value = null
    ipc.mockResolvedValueOnce(sample())
    context.value = current
    await Promise.resolve()
    expect(state.warning.value).toContain('重新核对')
    await state.confirm(previous)
    expect(write).not.toHaveBeenCalled()
  })

  it('回执缺少保护位置时阻止确认并刷新', async () => {
    const { state, synchronize } = await setup()
    ipc.mockResolvedValueOnce({ ...parents, ticket: '无保护', files: [], backup: '' })
    await state.inspect(true)
    expect(state.confirmation.value).toBeUndefined()
    expect(synchronize).toHaveBeenCalledOnce()
  })

  it('核对失败展示原始恢复信息，只读回一次', async () => {
    const { state, synchronize, write } = await setup()
    ipc.mockRejectedValueOnce('无法保护：备份目录')
    await state.inspect(true)
    expect(state.warning.value).toContain('无法保护：备份目录')
    expect(synchronize).toHaveBeenCalledTimes(1)
    expect(write).not.toHaveBeenCalled()
    expect(ipc).toHaveBeenCalledTimes(2)
  })

  it.each([true, false])('中止或继续失败保留备份与路径，重读实际状态且不自动重试，中止=%s', async abort => {
    const view = useGitWorkbench()
    const repo: GitRepository = {
      root: '工作树', branch: 'main', headState: 'branch', changes: [], writeToken: '索引', mergeState: { phase: 'conflicted' },
    }
    const run = vi.fn(async () => { throw new Error('已暂存甲，剩余乙，备份位于管理目录') })
    try {
      ipc.mockResolvedValueOnce(repo).mockResolvedValueOnce({ ...repo, writeToken: '新索引' })
      await view.open('项目')
      const previous = view.repository.value!
      const result = view.finishMerge(previous, abort, run)
      expect(view.writing.value).toBe('merge')
      expect(view.aborting.value).toBe(abort)
      await result
      expect(view.feedback.value?.error).toBe(true)
      expect(view.feedback.value?.text).toContain('已暂存甲，剩余乙，备份位于管理目录')
      expect(view.repository.value?.writeToken).toBe('新索引')
      expect(await view.finishMerge(previous, abort, run)).toBe(false)
      expect(run).toHaveBeenCalledOnce()
    } finally {
      view.dispose()
    }
  })

  it('编辑器只传配置标识，定位不传编辑器，启动失败原样返回', async () => {
    const file = { projectId: '项目', root: '根', path: '甲 文件' }
    ipc.mockRejectedValueOnce(new Error('启动失败'))
    await expect(openGitFile('项目', '根', file.path, false, 'webstorm')).rejects.toThrow('启动失败')
    expect(ipc).toHaveBeenLastCalledWith('git_open_file', { ...file, reveal: false, toolId: 'webstorm' })
    await openGitFile('项目', '根', file.path, true)
    expect(ipc).toHaveBeenLastCalledWith('git_open_file', { ...file, reveal: true })
  })
})
