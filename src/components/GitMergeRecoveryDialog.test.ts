import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, h, nextTick, ref } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { useGitMergeRecovery } from '@/composables/useGitMergeRecovery'
import { chooseDirectory } from '@/composables/useWorkspace'
import type { GitRepository } from '@/lib/git'
import type { MergeRecovery } from '@/lib/gitMergeRecovery'
import GitMergeRecoveryDialog from './GitMergeRecoveryDialog.vue'

/** 只替换原生边界和服务端没有的 Portal 挂载点，保留命令封装与真实模板。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))
vi.mock('@/composables/useWorkspace', () => ({ chooseDirectory: vi.fn() }))
vi.mock('reka-ui', async original => {
  const { defineComponent } = await import('vue')
  /** 将对话框插槽留在渲染树内，便于断言标题、按钮与差异内容。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

/** 等长修改、零字节和缺失必须各自保留语义，提交号与现场 HEAD 互不替代。 */
const report: MergeRecovery = {
  version: 2, root: 'D:/研发&设计', token: '核对专用令牌', head: 'a'.repeat(40), target: 'b'.repeat(40),
  commit: 'c'.repeat(40), currentHead: 'd'.repeat(40), indexStatus: 'changed',
  files: [
    { path: '文档/<标题>', before: 10, current: 10, status: 'changed' },
    { path: '空文件', before: null, current: 0, status: 'added' },
    { path: '已移走', before: 0, current: null, status: 'removed' },
    { path: '未变化', before: 2, current: 2, status: 'same' },
    { path: '均无', before: null, current: null, status: 'absent' },
  ],
}
/** 每个用例使用独立标签，结束时清理变更监听。 */
const cleanups: Array<() => void> = []

/** 模拟工作台提供的响应式属性，仓库刷新时允许短暂清空后恢复。 */
function mount() {
  const scope = effectScope()
  const project = ref({ id: '甲', path: report.root })
  const active = ref(true)
  const updating = ref(false)
  const repository = ref<GitRepository>({
    root: report.root, branch: 'main', headState: 'branch', writeToken: '工作台版本', changes: [], mergeState: { phase: 'recovery' },
  })
  const state = scope.run(() => useGitMergeRecovery({
    project: () => project.value, active: () => active.value, repository, updating,
  }))!
  cleanups.push(() => scope.stop())
  /** 使用同一个控制器检查每个交互阶段真正展示的内容。 */
  const render = () => renderToString(h(GitMergeRecoveryDialog, { state }))
  return { state, render, project, active, repository, updating }
}

/** 手动控制一次原生响应的到达顺序，用于旧错误、关闭后迟到等竞态。 */
function pending<T>() {
  let resolve!: (result: T) => void
  let reject!: (reason: string) => void
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail })
  return { promise, resolve, reject }
}

describe('合并备份核对', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => {
    for (const cleanup of cleanups.splice(0)) cleanup()
    vi.unstubAllGlobals()
  })

  it('只读清单展示两端与真实现场，点击后才按令牌读取单文件差异', async () => {
    const { state, render } = mount()
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockResolvedValueOnce(report)
    await state.inspect()
    expect(vi.mocked(invoke).mock.calls).toEqual([['git_merge_recovery', { projectId: '甲' }]])
    const html = await render()
    for (const text of [report.head, report.target, report.commit, report.currentHead!, '字节不同', '文档/&lt;标题&gt;',
      '已修改', '已新增', '已删除', '相同', '双方缺失', '缺失 → 0 B', '0 B → 缺失', '不能证明备份来源']) {
      expect(html).toContain(text)
    }
    expect(html).toContain('内容摘要核对通过')
    expect(html).not.toContain(report.token)
    vi.mocked(invoke).mockResolvedValueOnce({ kind: 'patch', content: '@@ -1 +1 @@\n-旧内容\n+当前编辑' })
    await state.select(report.files[0])
    expect(invoke).toHaveBeenLastCalledWith('git_merge_recovery_diff', {
      projectId: '甲', token: report.token, path: '文档/<标题>',
    })
    expect(await render()).toContain('+当前编辑')
  })

  it('旧版只提示结构核对且保留原件导出，未知版本不能交付导出令牌', async () => {
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce({ ...report, version: 1 }).mockResolvedValueOnce({ ...report, version: 3 })
    await state.inspect()
    const legacy = await render()
    expect(legacy).toContain('旧版 v1 仅核对清单结构')
    expect(legacy).toContain('不能证明备份来源')
    expect(legacy).not.toContain('摘要核对通过')
    expect(state.canExport.value).toBe(true)
    await state.inspect()
    expect(state.report.value).toBeNull()
    expect(state.canExport.value).toBe(false)
  })

  it('关闭重开后忽略旧清单，缺失 HEAD、索引和空清单均有提示', async () => {
    const { state, render } = mount()
    const old = pending<MergeRecovery>()
    vi.mocked(invoke).mockReturnValueOnce(old.promise)
      .mockResolvedValueOnce({ ...report, currentHead: null, indexStatus: 'missing', files: [] })
    const opening = state.inspect()
    state.close()
    await state.inspect()
    old.resolve(report)
    await opening
    const html = await render()
    expect(html).toContain('无法确定')
    expect(html).toContain('实际索引缺失')
    expect(html).toContain('清单中没有文件记录')
  })

  it('切文件丢弃旧错误，重新核对丢弃在途差异并撤销旧选择', async () => {
    const { state, render } = mount()
    const old = pending<never>()
    const late = pending<unknown>()
    vi.mocked(invoke).mockResolvedValueOnce(report).mockReturnValueOnce(old.promise)
      .mockResolvedValueOnce({ kind: 'binary', content: '二进制文件' }).mockReturnValueOnce(late.promise)
      .mockResolvedValueOnce({ ...report, token: '新核对', indexStatus: 'same' })
    await state.inspect()
    const first = state.select(report.files[0])
    await state.select(report.files[1])
    old.reject('旧错误')
    await first
    expect(await render()).toContain('二进制文件')
    const second = state.select(report.files[2])
    await state.inspect()
    late.resolve({ kind: 'text', content: '旧正文' })
    await second
    expect(state.diff.value).toBeNull()
    expect(state.selected.value).toBeNull()
    expect(await render()).toContain('字节相同')
  })

  it.each(['项目', '后台', '备份消失', '工作树'])('切换%s后不接收旧结果', async change => {
    const { state, active, project, repository } = mount()
    const read = pending<MergeRecovery>()
    vi.mocked(invoke).mockReturnValueOnce(read.promise)
    const opening = state.inspect()
    if (change === '项目') project.value.id = '乙'
    if (change === '后台') active.value = false
    if (change === '备份消失') repository.value.mergeState = undefined
    if (change === '工作树') repository.value.root = '其他目录'
    await nextTick()
    read.resolve(report)
    await opening
    expect(state.opened.value).toBe(false)
    expect(state.report.value).toBeNull()
  })

  it('拒绝错仓与不完整清单，差异过期后清空内容并允许重新核对', async () => {
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce({ ...report, root: '另一工作树' })
      .mockResolvedValueOnce({ ...report, files: [{ ...report.files[0], before: null }] })
      .mockResolvedValueOnce(report).mockRejectedValueOnce('备份已过期').mockResolvedValueOnce(report)
    for (let attempt = 0; attempt < 2; attempt++) {
      await state.inspect()
      expect(state.report.value).toBeNull()
      expect(await render()).toContain('请刷新仓库')
    }
    await state.inspect()
    await state.select(report.files[0])
    expect(await render()).toContain('备份已过期')
    expect(state.report.value).toBeNull()
    await state.inspect()
    expect(state.problem.value).toBe('')
  })

  it('取消选择和返回均不写入，确认只消费一次并保留完整的原生回执', async () => {
    const { state, render, repository, updating } = mount()
    const parent = 'D:/私人目录/备份'
    const destination = parent + '/新建的保全目录-001'
    const receipt = pending<string>()
    vi.mocked(invoke).mockResolvedValueOnce(report).mockReturnValueOnce(receipt.promise)
    vi.mocked(chooseDirectory).mockResolvedValueOnce(null).mockResolvedValue(parent)
    await state.inspect()
    await state.chooseParent()
    await state.confirm()
    expect(state.parent.value).toBe('')
    await state.chooseParent()
    const review = await render()
    for (const text of [parent, '明文', '原索引', '编号副本', '不包含当前编辑', '不恢复', '不修改源备份', '确认导出']) {
      expect(review).toContain(text)
    }
    state.back()
    await state.confirm()
    await state.chooseParent()
    // 目录选择器返回后窗口同步可能仍在进行，同版同步结束前不允许发送命令。
    updating.value = true
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(1)
    repository.value = { ...repository.value }
    await nextTick()
    updating.value = false
    const writing = state.confirm()
    await state.confirm()
    await state.inspect()
    state.back()
    expect(vi.mocked(invoke).mock.calls[1]).toEqual(['git_merge_recovery_export', {
      projectId: '甲', token: report.token, parent,
    }])
    expect(await render()).toContain('正在复核并导出备份')
    receipt.resolve(destination)
    await writing
    expect(await render()).toContain(destination)
    expect(await render()).toContain('恢复预览')
    expect(state.report.value).toBeNull()
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(2)
  })

  it.each(['关闭', '版本变化', '切换项目'])('选择父目录时%s，迟到路径不能用于导出', async change => {
    const { state, repository, project } = mount()
    const picker = pending<string>()
    vi.mocked(invoke).mockResolvedValueOnce(report)
    vi.mocked(chooseDirectory).mockReturnValueOnce(picker.promise)
    await state.inspect()
    const choosing = state.chooseParent()
    if (change === '关闭') state.close()
    if (change === '版本变化') repository.value.writeToken = '已更新'
    if (change === '切换项目') project.value.id = '乙'
    await nextTick()
    picker.resolve('D:/不应写入')
    await choosing
    await state.confirm()
    expect(state.parent.value).toBe('')
    expect(state.report.value).toBeNull()
    expect(invoke).toHaveBeenCalledTimes(1)
  })

  it('过期错误撤销确认，重新核对后不自动补发导出', async () => {
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce(report).mockRejectedValueOnce('备份已变化').mockResolvedValueOnce(report)
    vi.mocked(chooseDirectory).mockResolvedValueOnce('D:/导出')
    await state.inspect()
    await state.chooseParent()
    await state.confirm()
    expect(await render()).toContain('备份已变化')
    expect(state.parent.value).toBe('')
    await state.inspect()
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(3)
  })

  it('切仓后旧导出回执不能出现在新工作树中', async () => {
    const { state, project } = mount()
    const receipt = pending<string>()
    vi.mocked(invoke).mockResolvedValueOnce(report).mockReturnValueOnce(receipt.promise).mockResolvedValueOnce(report)
    vi.mocked(chooseDirectory).mockResolvedValueOnce('D:/导出')
    await state.inspect()
    await state.chooseParent()
    const writing = state.confirm()
    project.value.id = '乙'
    await nextTick()
    await state.inspect()
    receipt.resolve('D:/导出/甲')
    await writing
    expect(state.destination.value).toBe('')
    expect(state.report.value).toBe(report)
  })

  it('浏览器演示使用隔离样本，禁止原生读取和导出', async () => {
    vi.resetModules()
    vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=recovery' } })
    vi.mocked(isTauri).mockReturnValue(false)
    const api = await import('@/lib/gitMergeRecovery')
    const sample = await api.readRecovery('演示', '演示工作树')
    expect(await api.readRecoveryDiff('演示', sample.token, sample.files[0].path)).toMatchObject({ kind: 'patch' })
    expect(api.recoveryExportAvailable()).toBe(false)
    await expect(api.exportRecovery('演示', sample.token, 'D:/导出')).rejects.toThrow('桌面应用')
    expect(invoke).not.toHaveBeenCalled()
    expect(chooseDirectory).not.toHaveBeenCalled()
  })
})
