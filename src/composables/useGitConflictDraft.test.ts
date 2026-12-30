import { beforeEach, describe, expect, it, vi } from 'vitest'
import { reactive } from 'vue'
import { loadGitConflictDetail, type GitConflictDetail } from '@/lib/git'
import { useGitConflictDraft, type ConflictPreviewProps } from './useGitConflictDraft'

/** 只提供详情读取，试选、撤销和完整结果均不得依赖任何写入接口。 */
vi.mock('@/lib/git', () => ({ loadGitConflictDetail: vi.fn() }))

/** 保留混合换行、前导空白、空段、无换行末尾，以及与索引内容不同的标记正文。 */
function detail(): GitConflictDetail {
  return {
    path: '目录/冲突.txt', code: 'UU', working: { kind: 'notice', content: '无补丁' },
    renames: [], renameNote: null,
    stages: [{ stage: 2, mode: '100644', oid: '1'.repeat(40), preview: { kind: 'text', content: '索引内容' } }],
    draft: {
      token: '工作区版本',
      blocks: [
        { line: 2, before: '\ufeff 前\r\n', first: '\t甲\r\n', second: '乙\n', base: '' },
        { line: 11, before: '\n 中 \r\n', first: '', second: '丙', base: null },
      ],
      tail: ' 尾 ',
    },
  }
}

/** 模拟父组件整体替换详情或更换项目，同一路径和令牌也不能跨上下文复用。 */
function setup(initial = detail()) {
  /** 当前项目、列表版本和已核对路径。 */
  const props = reactive<ConflictPreviewProps>({ projectId: '项目甲', expected: '列表版本', detail: initial })
  /** 复核默认成功，个别测试覆盖成迟到、失效与失败。 */
  vi.mocked(loadGitConflictDetail).mockResolvedValue(initial)
  return { props, state: useGitConflictDraft(props) }
}

/** 由测试控制复核完成顺序，无需定时器或桌面进程。 */
function delayed() {
  /** 模拟旧快照在新请求之后成功。 */
  let resolve!: (value: GitConflictDetail) => void
  /** 模拟旧请求的迟到错误。 */
  let reject!: (reason: Error) => void
  vi.mocked(loadGitConflictDetail).mockReturnValueOnce(new Promise((ok, fail) => { resolve = ok; reject = fail }))
  return { resolve, reject }
}

describe('工作区冲突块只读试选', () => {
  beforeEach(() => { vi.resetAllMocks() })

  it.each([
    ['first', '\t甲\r\n'], ['second', '乙\n'], ['both', '\t甲\r\n乙\n'], ['reverse', '乙\n\t甲\r\n'], ['base', ''],
  ] as const)('选择 %s 仅在所有块选好并核对快照后原样拼接', async (choice, content) => {
    /** 首块有空基底，第二块缺少基底。 */
    const { state } = setup()
    expect(state.pending.value).toBe(2)
    state.choose(choice)
    state.index.value = 1
    state.choose('base')
    expect(state.pending.value).toBe(1)
    await state.previewResult()
    expect(loadGitConflictDetail).not.toHaveBeenCalled()
    expect(state.result.value).toBeNull()
    state.choose('second')
    expect(state.pending.value).toBe(0)
    expect(state.verifiedChoices.value).toBeNull()
    state.index.value = 0
    expect(state.choice.value).toBe(choice)
    await state.previewResult()
    expect(loadGitConflictDetail).toHaveBeenCalledExactlyOnceWith('项目甲', '目录/冲突.txt', '列表版本')
    expect(state.result.value).toBe('\ufeff 前\r\n' + content + '\n 中 \r\n丙 尾 ')
    expect(state.verifiedChoices.value).toEqual([choice, 'second'])
    state.choose(null)
    expect(state.verifiedChoices.value).toBeNull()
    expect(state.result.value).toBeNull()
    expect(state.pending.value).toBe(1)
  })

  it('选择空段可得到空文件，改选后必须重新复核，拼接不补分隔符', async () => {
    /** 单块文件没有任何前后文。 */
    const file = detail()
    file.draft = { token: '空段', blocks: [{ line: 1, before: '', first: '甲', second: '乙', base: '' }], tail: '' }
    /** 空字符串应与未通过复核的 null 区分。 */
    const { state } = setup(file)
    state.choose('base')
    await state.previewResult()
    expect(state.result.value).toBe('')
    expect(state.verifiedChoices.value).toEqual(['base'])
    state.choose('both')
    expect(state.result.value).toBeNull()
    await state.previewResult()
    expect(state.result.value).toBe('甲乙')
    expect(loadGitConflictDetail).toHaveBeenCalledTimes(2)
  })

  it.each(['令牌变化', '路径变化', '不再支持', '请求失败'])('%s 时在复核开始就撤回旧结果并给出提示', async reason => {
    /** 先获得有效结果，再用同一列表版本尝试重读。 */
    const { state } = setup()
    state.choose('second')
    state.index.value = 1
    state.choose('first')
    await state.previewResult()
    expect(state.result.value).not.toBeNull()
    /** 重新核对期间，旧结果不可见，重复触发不会新增请求。 */
    const slow = delayed()
    const checking = state.previewResult()
    expect(state.result.value).toBeNull()
    await state.previewResult()
    expect(loadGitConflictDetail).toHaveBeenCalledTimes(2)
    /** 四种失效均不能恢复上次结果。 */
    const changed = detail()
    if (reason === '令牌变化') changed.draft!.token = '工作区已变化'
    if (reason === '路径变化') changed.path = '另一个文件'
    if (reason === '不再支持') {
      changed.draft = null
      changed.draftNote = '标记已移除'
    }
    if (reason === '请求失败') slow.reject(new Error('无法读取'))
    else slow.resolve(changed)
    await checking
    expect(state.result.value).toBeNull()
    expect(state.error.value).toContain(reason === '不再支持' ? '标记已移除' : '刷新')
    expect(state.checking.value).toBe(false)
  })

  it.each(['换项目', '换列表', '同路径刷新', '换文件', '撤销', '离开试选'])('%s 后丢弃在途复核，不串入新页面', async action => {
    /** 先保持一份旧结果在途，之后模拟上下文销毁或主动撤销。 */
    const { props, state } = setup()
    state.choose('both')
    state.index.value = 1
    state.choose('first')
    const old = delayed()
    const pending = state.previewResult()
    if (action === '换项目') props.projectId = '项目乙'
    else if (action === '换列表') props.expected = '另一版本'
    else if (action === '同路径刷新') props.detail = detail()
    else if (action === '换文件') props.detail = { ...detail(), path: '乙' }
    else if (action === '撤销') state.choose(null)
    else state.hideResult()
    expect(state.checking.value).toBe(false)
    expect(state.pending.value).toBe(action === '撤销' ? 1 : action === '离开试选' ? 0 : 2)
    old.resolve(detail())
    await pending
    expect(state.result.value).toBeNull()
    expect(state.error.value).toBe('')
  })

  it('改选后的旧错误不覆盖新复核的加载状态或结果', async () => {
    /** 先发起一次即将失败的请求。 */
    const { state } = setup()
    state.choose('first')
    state.index.value = 1
    state.choose('first')
    const old = delayed()
    const previous = state.previewResult()
    state.choose('second')
    /** 在旧错误返回前发起第二次复核。 */
    const current = delayed()
    const next = state.previewResult()
    old.reject(new Error('迟到错误'))
    await previous
    expect(state.checking.value).toBe(true)
    expect(state.error.value).toBe('')
    current.resolve(detail())
    await next
    expect(state.result.value).toContain('丙 尾 ')
  })
})
