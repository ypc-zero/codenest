import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { ref } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { GitChange, GitConflictDetail, GitRepository } from '@/lib/git'
import type { ConflictReview } from '@/lib/gitConflictWrite'
import { useGitWorkbench } from './useGitWorkbench'

/** 仅替换桌面通信，工作台的读写互斥、请求字段和刷新流程均执行真实代码。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: () => true }))

/** 刻意让写回前后路径与列表令牌相同，避免仅靠列表版本判断快照。 */
const file: GitChange = { path: '目录/甲.txt', layer: 'unstaged', originalPath: null, status: 'U' }
/** 同树第二个文件用于模拟选择切换。 */
const other = { ...file, path: '乙.txt' }
/** 普通合并冲突，仍需外部处理暂存。 */
const repo: GitRepository = {
  root: '工作树', branch: 'main', headState: 'branch', changes: [file, other],
  mergeState: { phase: 'conflicted' }, writeToken: '列表',
}
/** 选择空段，模拟工作区变成空文件且没有组合差异。 */
const original: GitConflictDetail = {
  path: file.path, code: 'UU', renameNote: null, renames: [], working: { kind: 'notice', content: '无组合差异' },
  stages: ([2, 3] as const).map(stage => ({ stage, mode: '100644', oid: String(stage).repeat(40),
    preview: { kind: 'text', content: '' } })),
  draft: { blocks: [{ line: 1, before: '', first: '', second: '下半', base: null }], token: '原文', tail: '' },
}
/** 后端独立生成的核对结果。 */
const review: ConflictReview = {
  path: file.path, root: repo.root, restore: false, beforeSize: 30, afterSize: 0,
  ticket: '票据', backup: '管理目录/备份', diff: { kind: 'patch', content: '-标记' },
}
/** 每次读取详情均创建新对象，不把旧选择留在模拟后端。 */
let detail: GitConflictDetail
/** 统一回收每例创建的工作台，避免跨标签监听泄漏。 */
const views: ReturnType<typeof useGitWorkbench>[] = []
/** 使用真实的选择查询，首次加载从未核对状态开始。 */
async function setup(id = '项目', visible = ref(true)) {
  /** 每个实例有独立的文件选择和写入提示。 */
  const view = useGitWorkbench(() => visible.value)
  views.push(view)
  await view.open(id)
  await view.select(file)
  return view
}

describe('冲突写回和原件还原共用工作树锁', () => {
  beforeEach(() => {
    detail = original
    vi.mocked(invoke).mockReset().mockImplementation(async (name, args) => {
      if (name === 'git_repository') return repo
      if (name === 'git_conflict_detail') return { ...detail, path: (args as { path: string }).path }
      if (name === 'git_conflict_review') return { ...review, restore: !detail.draft }
      if (name === 'git_conflict_apply') {
        /** 磁盘变化只体现在后续详情中，索引仍未合并。 */
        const restore = !detail.draft
        detail = restore ? original : { ...original, draft: null }
        return { restore, backup: review.backup }
      }
      throw new Error('意外命令 ' + name)
    })
  })
  afterEach(() => { views.splice(0).forEach(view => view.dispose()) })

  it('只确认一次，自动重读，重新打开后可独立核对并还原原件', async () => {
    /** 保留提交草稿，真实确认前不应写任何内容。 */
    const view = await setup()
    view.message.value = '原有提交草稿'
    await view.reviewConflict(view.conflict.value!, ['first'])
    expect(invoke).toHaveBeenCalledTimes(3)
    /** 两次点击持有同一回执，第二次不能进入原生层。 */
    const shown = view.conflictReview.value!
    const writing = view.confirmConflict(shown)
    expect(view.conflict.value).toBeNull()
    expect(await view.confirmConflict(shown)).toBe(false)
    expect(await writing).toBe(true)
    expect(view.feedback.value?.text).toContain(review.backup)
    expect(view.feedback.value?.text).toContain(file.path)
    expect(view.feedback.value?.text).toContain('仍未合并')
    expect(view.message.value).toBe('原有提交草稿')
    view.message.value = ''
    expect(view.conflict.value?.draft).toBeNull()
    expect(view.selected.value?.status).toBe('U')
    view.dispose()
    /** 新实例没有上次票据，完全依赖无草稿的当前详情。 */
    const next = await setup()
    await next.reviewConflict(next.conflict.value!, null)
    expect(next.conflictReview.value?.restore).toBe(true)
    expect(await next.confirmConflict(shown)).toBe(false)
    expect(await next.confirmConflict(next.conflictReview.value!)).toBe(true)
    expect(next.conflict.value?.draft).toEqual(original.draft)
    expect(vi.mocked(invoke).mock.calls.filter(([name]) => name === 'git_conflict_apply')).toEqual(
      [['原文', ['first']], [null, []]].map(([draftToken, choices]) => ['git_conflict_apply', {
        projectId: '项目', request: { expected: repo.writeToken, path: file.path, draftToken, choices }, ticket: review.ticket,
      }]))
    expect(vi.mocked(invoke).mock.calls.some(([name]) => name === 'git_set_staged')).toBe(false)
  })

  it.each(['文件', '项目', '同路径刷新', '撤回', '后台'])('切换%s后丢弃迟到核对，不能提交', async action => {
    /** 可见性与在途查询由用例独立控制。 */
    const visible = ref(true)
    const view = await setup('甲', visible)
    /** 延迟回执，模拟切换期间返回相同路径和版本。 */
    let finish!: (response: ConflictReview) => void
    vi.mocked(invoke).mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    const pending = view.reviewConflict(view.conflict.value!, ['first'])
    await view.reviewConflict(view.conflict.value!, ['first'])
    expect(invoke).toHaveBeenCalledTimes(3)
    if (action === '文件') await view.select(other)
    else if (action === '项目') await view.open('乙')
    else if (action === '同路径刷新') await view.synchronize()
    else if (action === '撤回') view.cancelConflictReview()
    else visible.value = false
    finish(review)
    await pending
    expect(view.conflictReview.value).toBeNull()
    expect(view.reviewingConflict.value).toBe(false)
    expect(await view.confirmConflict(review)).toBe(false)
  })

  it('丢弃无效选择，核对拒绝后只能重读，写入拒绝后自动刷新', async () => {
    /** 缺少基底时不允许构造基底选择。 */
    const view = await setup()
    const initial = view.conflict.value!
    for (const choices of [null, [], ['base'], ['first', 'second']] as const) {
      await view.reviewConflict(initial, choices && [...choices])
    }
    expect(invoke).toHaveBeenCalledTimes(2)
    vi.mocked(invoke).mockRejectedValueOnce('原文已变化')
    await view.reviewConflict(initial, ['first'])
    expect(view.diffError.value).toContain('原文已变化')
    expect(view.conflict.value).toBeNull()
    await view.synchronize()
    await view.reviewConflict(initial, ['first'])
    expect(view.conflictReview.value).toBeNull()
    await view.reviewConflict(view.conflict.value!, ['second'])
    vi.mocked(invoke).mockRejectedValueOnce('票据过期')
    expect(await view.confirmConflict(view.conflictReview.value!)).toBe(false)
    expect(view.feedback.value).toEqual({ error: true, text: '票据过期' })
    expect(view.conflictReview.value).toBeNull()
    expect(view.conflict.value?.draft).toEqual(original.draft)
  })

  it('同树并行确认只发一个命令，另一标签随写入完成重读', async () => {
    /** 两个不同项目实际指向同一工作树。 */
    const a = await setup('甲')
    const b = await setup('乙')
    await a.reviewConflict(a.conflict.value!, ['first'])
    await b.reviewConflict(b.conflict.value!, ['second'])
    /** 先保留另一个标签的旧按钮回执。 */
    const stale = b.conflictReview.value!
    const pending = a.confirmConflict(a.conflictReview.value!)
    expect(b.peerWriting.value).toBe(true)
    expect(await b.confirmConflict(stale)).toBe(false)
    await pending
    expect(b.conflict.value?.draft).toBeNull()
    expect(vi.mocked(invoke).mock.calls.filter(([name]) => name === 'git_conflict_apply')).toHaveLength(1)
  })
})
