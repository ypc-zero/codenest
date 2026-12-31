import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { GitChange, GitDiff, GitRepository } from '@/lib/git'
import type { PartialPreview } from '@/lib/gitPartial'
import { useGitWorkbench } from './useGitWorkbench'

/** 仅替换桌面命令，真实工作台和前端 IPC 适配层一起参与回归。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))

/** 同一文件在两层都有变化。两个同名仓库故意复用相同的列表令牌。 */
const file: GitChange = { path: '入口.ts', layer: 'unstaged', status: 'M', originalPath: null }
const repo: GitRepository = { root: '临时工作树', headState: 'branch', branch: 'main', writeToken: '列表',
  changes: [file, { ...file, layer: 'staged' }] }
/** 末尾两行分属另一个块，中间包含不可选的上下文。 */
const diff: GitDiff = { kind: 'patch', content: '--- a\n+++ b\n@@ -1,2 +1,2 @@\n-旧\n+新\n 同\n@@ -12 +12 @@\n-甲\n+乙\n' }
const preview: PartialPreview = { token: '原始版本', diff, hunks: [{ header: 2, start: 3, end: 6 }, { header: 6, start: 7, end: 9 }] }
/** 控制前后台切换、预览响应和写入结果，不用计时器模拟先后顺序。 */
const visible = ref(true)
const read = vi.fn<() => Promise<PartialPreview>>()
const apply = vi.fn<() => Promise<void>>()
let view: ReturnType<typeof useGitWorkbench>

/** 进入选择，选择两个不相邻的变化并打开确认框。 */
async function inspect() {
  const state = view.fineStage
  await state.start()
  state.toggle(8)
  state.toggle(3)
  state.inspect()
  expect(state.review.value).toBeDefined()
  return state.review.value!
}

beforeEach(async () => {
  visible.value = true
  vi.resetAllMocks()
  read.mockResolvedValue(preview)
  apply.mockResolvedValue(undefined)
  vi.mocked(invoke).mockImplementation(async command => {
    switch (command) {
      case 'git_repository': return repo
      case 'git_file_diff': return diff
      case 'git_partial_preview': return read()
      case 'git_partial_apply': return apply()
      case 'git_set_staged': return
      default: throw new Error('未预期的命令 ' + command)
    }
  })
  view = useGitWorkbench(() => visible.value)
  await view.open('甲')
  await view.select(file)
})
afterEach(() => view.dispose())

describe('工作台按块与按行选择', () => {
  it('方向键焦点独立于选区，混合块可补全或取消，确认期间不可编辑', async () => {
    const state = view.fineStage
    await state.start()
    expect(state.selection.value?.focus).toBe(2)
    state.focus(6)
    state.focus(5)
    expect(state.selection.value?.focus).toBe(6)
    state.toggle(8)
    state.toggle(3)
    state.toggle(2)
    state.toggle(5)
    expect(state.selection.value?.selected).toEqual(new Set([3, 4, 8]))
    state.toggle(2)
    state.inspect()
    state.toggle(7)
    expect(state.review.value?.selection.selected).toEqual(new Set([8]))
    state.review.value = undefined
    expect(state.selection.value?.selected).toEqual(new Set([8]))
    state.reset()
    expect(state.selection.value).toBeUndefined()
    expect(apply).not.toHaveBeenCalled()
  })

  it.each(['unstaged', 'staged'] as const)('%s 确认只发送原令牌与非连续范围，重复确认和同树整文件写入被拦截', async layer => {
    await view.select(repo.changes.find(change => change.layer === layer)!)
    const peer = useGitWorkbench()
    try {
      await peer.open('乙')
      const receipt = await inspect()
      let finish!: () => void
      apply.mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve }))
      view.message.value = '保留草稿'
      const pending = view.confirmPartial(receipt)
      expect(peer.peerWriting.value).toBe(true)
      await peer.toggleStaged(file)
      await view.confirmPartial(receipt)
      expect(invoke).toHaveBeenCalledWith('git_partial_preview', { projectId: '甲', path: file.path, expected: '列表', layer })
      expect(invoke).toHaveBeenCalledWith('git_partial_apply', { projectId: '甲', path: file.path, expected: '列表', layer,
        token: '原始版本', ranges: [{ start: 3, end: 4 }, { start: 8, end: 9 }] })
      expect(apply).toHaveBeenCalledOnce()
      expect(invoke).not.toHaveBeenCalledWith('git_set_staged', expect.anything())
      finish()
      await pending
      expect(view.selected.value?.layer).toBe(layer)
      expect(view.message.value).toBe('保留草稿')
      expect(view.fineStage.selection.value).toBeUndefined()
    } finally {
      peer.dispose()
    }
  })

  it.each(['取消', '窗口失焦', '标签隐藏', '切仓', '换层', '外部刷新', '令牌更新'])('%s 后旧确认无效，同一路径重新进入也不能复用', async reason => {
    const receipt = await inspect()
    const state = view.fineStage
    if (reason === '取消') state.review.value = undefined
    if (reason === '窗口失焦') state.reset()
    if (reason === '标签隐藏') visible.value = false
    if (reason === '切仓') await view.open('乙')
    if (reason === '换层') await view.select(repo.changes[1])
    if (reason === '外部刷新') await view.synchronize()
    if (reason === '令牌更新') view.repository.value = { ...repo, writeToken: '另一版本' }
    expect(state.review.value).toBeUndefined()
    if (reason !== '取消') expect(state.selection.value).toBeUndefined()
    await view.confirmPartial(receipt)
    visible.value = true
    await view.open('甲')
    await view.select(file)
    await inspect()
    await view.confirmPartial(receipt)
    expect(apply).not.toHaveBeenCalled()
  })

  it('刷新期间丢弃迟到的预览，不覆盖同路径后来的选择', async () => {
    let finish!: (value: PartialPreview) => void
    read.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    const pending = view.fineStage.start()
    await view.synchronize()
    // 仓库列表先交付，工作区差异另行异步重读，入口在两者就绪后才可用。
    await vi.waitFor(() => expect(view.diff.value).toEqual(diff))
    const current = await inspect()
    finish({ ...preview, token: '迟到' })
    await pending
    expect(view.fineStage.review.value).toBe(current)
    await view.confirmPartial(current)
    expect(invoke).toHaveBeenCalledWith('git_partial_apply', expect.objectContaining({ token: '原始版本' }))
  })

  it('原生拒绝过期令牌时明确提示，读回仓库，不重试或回退到整文件', async () => {
    apply.mockRejectedValueOnce('文件或补丁已变化，请重新预览并选择。')
    const receipt = await inspect()
    await view.confirmPartial(receipt)
    await view.confirmPartial(receipt)
    expect(view.feedback.value?.text).toContain('预览已过期')
    expect(view.feedback.value?.error).toBe(true)
    expect(apply).toHaveBeenCalledOnce()
    expect(vi.mocked(invoke).mock.calls.filter(([name]) => name === 'git_repository')).toHaveLength(2)
    expect(invoke).not.toHaveBeenCalledWith('git_set_staged', expect.anything())
  })

  it('预览坐标缺失或空令牌不能进入选择，原有整文件操作仍可执行', async () => {
    for (const invalid of [{ ...preview, token: ' ' }, { ...preview, hunks: [] }]) {
      read.mockResolvedValueOnce(invalid)
      await view.fineStage.start()
      expect(view.fineStage.selection.value).toBeUndefined()
      expect(view.fineStage.error.value).toBeTruthy()
    }
    await view.toggleStaged(file)
    expect(invoke).toHaveBeenCalledWith('git_set_staged', { projectId: '甲', change: file, expected: '列表' })
    expect(apply).not.toHaveBeenCalled()
  })
})
