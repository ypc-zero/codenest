import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, h, nextTick, ref } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { chooseDirectory } from '@/composables/useWorkspace'
import { useGitRecoveryPreview } from '@/composables/useGitRecoveryPreview'
import { rebuildRecovery, type RecoveryPreview } from '@/lib/gitRecoveryPreview'
import GitRecoveryPreviewDialog from './GitRecoveryPreviewDialog.vue'

/** 复用真实弹窗和命令封装，隔离原生读写与服务端不存在的 Portal 节点。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))
vi.mock('@/composables/useWorkspace', () => ({ chooseDirectory: vi.fn() }))
vi.mock('reka-ui', async original => {
  const { defineComponent } = await import('vue')
  /** 将弹窗内容保留在当前渲染树，核对真实可见的文本和按钮状态。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

/** 目录选择结果与原生解析后的目录有意不同，令牌必须与返回的目录配对。 */
const source = 'D:/导出/副本'
const parent = 'E:/私人目录'
const report: RecoveryPreview = {
  source: 'D:/原生路径/副本', version: 2, token: '只用一次的令牌', indexSize: 128,
  head: 'a'.repeat(40), target: 'b'.repeat(40), commit: 'c'.repeat(40),
  files: [{ path: '文档/<标题>', size: 15 }, { path: '空文件', size: 0 }, { path: '不存在', size: null }],
}
/** 停止各用例的工作台生命周期，避免监听器跨用例保留预览。 */
const cleanups: Array<() => void> = []

/** 无需提供原仓库或合并现场，只模拟标签活动状态。 */
function mount() {
  const active = ref(true)
  const project = ref({ id: '甲', path: 'D:/无关项目' })
  const scope = effectScope()
  const state = scope.run(() => useGitRecoveryPreview(() => active.value, () => project.value))!
  cleanups.push(() => scope.stop())
  /** 按当前阶段重新渲染弹窗，验证令牌从未显示。 */
  const render = () => renderToString(h(GitRecoveryPreviewDialog, { state }))
  return { state, active, project, render, scope }
}

/** 延迟原生返回以覆盖在途关闭、重新打开和确认连击。 */
function pending<T>() {
  let resolve!: (result: T) => void
  const promise = new Promise<T>(ok => { resolve = ok })
  return { promise, resolve }
}

describe('独立恢复预览', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => {
    for (const cleanup of cleanups.splice(0)) cleanup()
    vi.unstubAllGlobals()
  })

  it('顶栏先展示说明，只读取所选目录，合计排除索引与缺失项且保留零字节文件', async () => {
    const { state, render } = mount()
    await state.open()
    expect(await render()).toContain('无需打开原仓库')
    expect(chooseDirectory).not.toHaveBeenCalled()
    vi.mocked(chooseDirectory).mockResolvedValueOnce(null).mockResolvedValueOnce(source)
    await state.inspect()
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockResolvedValueOnce(report)
    await state.inspect()
    expect(vi.mocked(invoke).mock.calls).toEqual([['git_recovery_preview', { source }]])
    const html = await render()
    for (const text of [report.head, report.target, report.commit, report.source, '128 B · 不写入', '文档/&lt;标题&gt;',
      '15 B', '0 B', '缺失 · 跳过', '合计 2 个', '跳过 1 个', '摘要核对通过', '不能证明备份来源']) {
      expect(html).toContain(text)
    }
    expect(html).not.toContain(report.token)
    expect(state.totals.value).toEqual({ count: 2, bytes: 15, skipped: 1 })
    expect(state.canRebuild.value).toBe(true)
  })

  it.each([
    { ...report, version: 1 },
    { ...report, files: [] },
    { ...report, files: [{ path: '缺失', size: null }] },
  ])('旧副本和无原件的清单可预览但不能重建 %#', async sample => {
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce(sample)
    await state.open(source)
    expect(state.canRebuild.value).toBe(false)
    expect(await render()).toContain(sample.version === 1 ? '旧版没有内容摘要' : '没有可重建的原件')
    await state.chooseParent()
    await state.confirm()
    expect(chooseDirectory).not.toHaveBeenCalled()
    expect(invoke).toHaveBeenCalledTimes(1)
  })

  it.each([
    { version: 3 }, { token: '' }, { indexSize: -1 }, { source: '' }, { commit: null },
    { files: [report.files[0], report.files[0]] }, { files: [{ path: '坏记录', size: -1 }] },
    { files: [{ path: '无大小' }] },
  ])('拒绝不完整或矛盾的原生回执 %#', async invalid => {
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce({ ...report, ...invalid })
    await state.open(source)
    expect(state.report.value).toBeNull()
    expect(await render()).toContain('预览信息不完整')
  })

  it('从导出回执直接预览，取消和返回均不写入，二次确认只发送一次', async () => {
    const { state, render } = mount()
    const receipt = pending<string>()
    vi.mocked(invoke).mockResolvedValueOnce(report).mockReturnValueOnce(receipt.promise)
    vi.mocked(chooseDirectory).mockResolvedValueOnce(null).mockResolvedValue(parent)
    await state.open(source)
    expect(chooseDirectory).not.toHaveBeenCalled()
    expect(invoke).toHaveBeenCalledWith('git_recovery_preview', { source })
    await state.chooseParent()
    await state.confirm()
    expect(state.parent.value).toBe('')
    await state.chooseParent()
    const html = await render()
    for (const text of [report.source, parent, '重建 2 个文件', '跳过 1 个', '全新目录', 'files/', 'manifest.json',
      '不写入索引', '不修改工作树', '不移除源副本', '返回预览', '确认重建']) expect(html).toContain(text)
    state.back()
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(1)
    await state.chooseParent()
    const writing = state.confirm()
    state.close()
    state.back()
    await state.inspect()
    await state.confirm()
    expect(await render()).toContain('正在复核并重建文件')
    expect(vi.mocked(invoke).mock.calls[1]).toEqual(['git_recovery_rebuild', {
      source: report.source, token: report.token, parent,
    }])
    receipt.resolve(parent + '/新目录-001')
    await writing
    expect(await render()).toContain(parent + '/新目录-001')
    expect(state.report.value).toBeNull()
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(2)
  })

  it('关闭重开不接收旧清单，重选遇到摘要错误时撤销旧令牌', async () => {
    const { state, render } = mount()
    const old = pending<RecoveryPreview>()
    vi.mocked(invoke).mockReturnValueOnce(old.promise).mockResolvedValueOnce(report).mockRejectedValueOnce('摘要不符')
    const opening = state.open(source)
    state.close()
    await state.open(source)
    old.resolve({ ...report, token: '过期' })
    await opening
    expect(state.report.value).toBe(report)
    vi.mocked(chooseDirectory).mockResolvedValueOnce(source)
    await state.inspect()
    expect(await render()).toContain('摘要不符')
    expect(state.report.value).toBeNull()
    expect(state.canRebuild.value).toBe(false)
  })

  it.each(['关闭', '切换标签', '切换项目', '销毁'])('选择父目录时%s，丢弃迟到路径', async change => {
    const { state, active, project, scope } = mount()
    const picker = pending<string>()
    vi.mocked(invoke).mockResolvedValueOnce(report)
    vi.mocked(chooseDirectory).mockReturnValueOnce(picker.promise)
    await state.open(source)
    const choosing = state.chooseParent()
    if (change === '关闭') state.close()
    if (change === '切换标签') active.value = false
    if (change === '切换项目') project.value.id = '乙'
    if (change === '销毁') scope.stop()
    await nextTick()
    picker.resolve(parent)
    await choosing
    await state.confirm()
    expect(state.opened.value).toBe(false)
    expect(state.parent.value).toBe('')
    expect(invoke).toHaveBeenCalledTimes(1)
  })

  it('同一轮切出又返回也撤销确认，迟到的写入回执不覆盖新预览', async () => {
    const { state, active, project } = mount()
    const receipt = pending<string>()
    vi.mocked(invoke).mockResolvedValueOnce(report).mockResolvedValueOnce(report)
      .mockReturnValueOnce(receipt.promise).mockResolvedValueOnce(report)
    vi.mocked(chooseDirectory).mockResolvedValue(parent)
    await state.open(source)
    await state.chooseParent()
    active.value = false
    active.value = true
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(1)
    await state.open(source)
    await state.chooseParent()
    const writing = state.confirm()
    project.value.path = 'D:/新项目'
    await state.open(source)
    receipt.resolve(parent + '/此前的回执')
    await writing
    expect(state.destination.value).toBe('')
    expect(state.report.value).toBe(report)
  })

  it('打开源目录选择器时关闭不读取迟到路径，选择器出错后仍能重新预览', async () => {
    const { state, render } = mount()
    const picker = pending<string>()
    vi.mocked(chooseDirectory).mockReturnValueOnce(picker.promise).mockRejectedValueOnce('选择器不可用').mockResolvedValueOnce(source)
    await state.open()
    const choosing = state.inspect()
    state.close()
    await state.open()
    picker.resolve(source)
    await choosing
    await state.inspect()
    expect(await render()).toContain('选择器不可用')
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockResolvedValueOnce(report)
    await state.inspect()
    expect(state.problem.value).toBe('')
    expect(state.report.value).toBe(report)
  })

  it.each(['副本已过期', '未收到新目录'])('重建失败后撤销令牌且不补发，%s', async reason => {
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce({ ...report, files: [report.files[1]] })
    if (reason === '副本已过期') vi.mocked(invoke).mockRejectedValueOnce(reason)
    else vi.mocked(invoke).mockResolvedValueOnce('相对路径')
    vi.mocked(chooseDirectory).mockResolvedValueOnce(parent)
    await state.open(source)
    await state.chooseParent()
    await state.confirm()
    expect(await render()).toContain(reason)
    expect(state.parent.value).toBe('')
    expect(state.report.value).toBeNull()
    await state.confirm()
    expect(invoke).toHaveBeenCalledTimes(2)
  })

  it('浏览器禁止原生选择、读取及重建，只读演示使用隔离清单', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    const { state, render } = mount()
    await state.open()
    await state.inspect()
    await state.chooseParent()
    expect(await render()).toContain('请在桌面应用中')
    await expect(rebuildRecovery(report, parent)).rejects.toThrow('桌面应用')
    vi.resetModules()
    vi.stubGlobal('window', { location: { search: '?previewGit=1' } })
    const api = await import('@/lib/gitRecoveryPreview')
    expect((await api.readRecoveryPreview(source)).source).toContain('演示目录')
    await expect(api.rebuildRecovery(report, parent)).rejects.toThrow('桌面应用')
    expect(invoke).not.toHaveBeenCalled()
    expect(chooseDirectory).not.toHaveBeenCalled()
  })
})
