import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, h, ref, type EffectScope } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { useGitAddRemote } from '@/composables/useGitAddRemote'
import { exampleAddress, type AddRemotePreview, type AddRemoteRequest } from '@/lib/gitAddRemote'
import GitAddRemoteDialog from './GitAddRemoteDialog.vue'

/** 用模拟桥接区分桌面交互和只读演示，普通浏览器的拒绝边界另由 IPC 测试覆盖。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))
vi.mock('@/lib/git', () => ({ get previewGit() { return !isTauri() } }))
/** 服务端没有 body 传送目标，只在原位展开弹窗，保留真实的 Reka UI 组件和无障碍属性。 */
vi.mock('reka-ui', async original => {
  /** 与实际弹窗共用 Vue 组件实例，避免把待验证的输入和按钮替换成占位符。 */
  const { defineComponent } = await import('vue')
  /** 只转交默认插槽，不向内容注入额外的标签或属性。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

/** 使用虚构目录和会在原始地址中出现的独特片段，检测确认和写入页是否仍含隐藏输入。 */
const address = 'ssh://sample-user@git.example.invalid:2222/private-team/secret-repo.git'
/** 除令牌之外，这四个字段应与用户在确认页看到的文字一致。 */
const checked: AddRemotePreview = {
  root: 'D:/隔离工作树', remote: 'origin', endpoint: 'SSH · git.example.invalid:2222',
  fetchSpec: '+refs/heads/*:refs/remotes/origin/*', token: '禁止展示的令牌',
}
/** 每个用例在独立作用域内模拟当前工作台，完成后停止全部侦听。 */
let scope: EffectScope

/** 用真实控制器驱动弹窗，已存在的远端只提供名称，不传入地址列表。 */
function dialog(names: string[] = [], remote?: string) {
  /** 独立记录用户确认，测试不执行本机写入。 */
  const addRemote = vi.fn<(request: AddRemoteRequest) => Promise<void>>().mockResolvedValue(undefined)
  /** 模拟仍无提交的工作树；浏览器样例和正式预检分别使用自己的根目录。 */
  const state = scope.run(() => useGitAddRemote({
    projectId: () => '项目', active: () => true, revision: ref(1), updating: ref(false), remotes: ref(names), readingRemotes: ref(false),
    repository: ref({
      root: isTauri() ? checked.root : '演示工作树', headState: 'unborn', branch: 'main', changes: [], writeToken: isTauri() ? '版本' : '',
    }),
    addRemote, restoreFocus: vi.fn(),
  }))!
  state.open(remote)
  /** 反复渲染同一个弹窗状态，检查整个标记而非只检查可见文字。 */
  function render() {
    return renderToString(h(GitAddRemoteDialog, { state }))
  }
  return { state, addRemote, render }
}

beforeEach(() => {
  vi.resetAllMocks()
  vi.mocked(isTauri).mockReturnValue(true)
  scope = effectScope()
})

afterEach(() => { scope.stop() })

describe('编辑远端地址弹窗', () => {
  it('锁定已有名称，新地址初始为空，核对页仅显示新旧摘要并提示获取、推送和跟踪范围', async () => {
    /** 测试以侧栏传入的名称打开，不向组件提供原地址。 */
    const { state, render, addRemote } = dialog(['origin'], 'origin')
    const form = await render()
    expect(form).toContain('编辑远端地址')
    expect(form).toContain('原地址已隐藏')
    expect(form).toMatch(/<input[^>]*id="add-remote-name"[^>]*readonly/)
    // Vue 服务端渲染会将空字符串简写成独立的 value 属性，两种标记都须保证没有预填地址。
    expect(form).toMatch(/<input[^>]*id="add-remote-address"[^>]*\svalue(?:="")?(?:\s|>)/)
    expect(form).not.toMatch(/添加远端|已存在|确认修改|sample-user/)
    expect(invoke).not.toHaveBeenCalled()
    state.input.address = address
    /** 额外字段模拟异常返回的旧地址、获取规则和诊断，确认页不应暴露它们。 */
    const previousEndpoint = 'HTTPS · old.invalid'
    vi.mocked(invoke).mockResolvedValueOnce({ ...checked, previousEndpoint, previousAddress: 'https://old.invalid/旧路径' })
    await state.inspect()
    const review = await render()
    for (const field of ['确认修改远端地址', '原地址摘要', previousEndpoint, '新地址摘要', checked.endpoint, '关联工作树',
      '获取和推送', '不联网', '不改变已有跟踪关系', '返回修改']) expect(review).toContain(field)
    expect(review).toMatch(/<button[^>]*type="button"[^>]*>确认修改<\/button>/)
    expect(review).not.toMatch(/<form|<input|旧路径|sample-user|private-team|secret-repo|禁止展示的令牌|refs\/heads|确认添加/)
    expect(addRemote).not.toHaveBeenCalled()
    state.back()
    expect(state.canConfirm.value).toBe(false)
    expect(await render()).not.toContain(previousEndpoint)
  })

  it('新旧主机相同仍提示核对路径，写入时清空原始输入并阻止重复提交', async () => {
    /** 即使路径不同，脱敏后的新旧主机也可能完全一致。 */
    const { state, render } = dialog(['origin'], 'origin')
    state.input.address = address
    vi.mocked(invoke).mockResolvedValueOnce({ ...checked, previousEndpoint: checked.endpoint })
    await state.inspect()
    expect(await render()).toContain('即使摘要相同')
    const writing = state.confirm()
    const saving = await render()
    expect(saving).toContain('正在修改远端地址')
    expect(saving).not.toMatch(/确认修改|返回修改|<input|sample-user|secret-repo|禁止展示的令牌/)
    await writing
  })

  it('演示只对样例远端展示固定摘要，确认按钮始终禁用', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    /** 复用内置 backup 的只读获取摘要，不能根据待修改名称拼接旧地址。 */
    const { state, render, addRemote } = dialog(['origin', 'backup'], 'backup')
    await state.inspect()
    const review = await render()
    expect(review).toContain('SSH · backup.example')
    expect(review).toContain('HTTPS · git.example.com')
    expect(review).toMatch(/<button[^>]*disabled[^>]*>确认修改/)
    await state.confirm()
    expect(invoke).not.toHaveBeenCalled()
    expect(addRemote).not.toHaveBeenCalled()
  })
})

describe('添加远端独立弹窗', () => {
  it('名称被占用时直接说明，只有预览可提交，地址输入不参与历史补全', async () => {
    /** 模拟已有不同大小写的 origin，不能默认覆盖或错误引导。 */
    const { state, render } = dialog(['ORIGIN'])
    /** 首屏应告诉用户真实影响范围与后续手动获取入口。 */
    const html = await render()
    for (const label of ['添加远端', 'origin 已存在，请填写新的远端名称', '远端名称', '仓库地址', '关联工作树',
      'git@host:owner/repo.git', '本机仓库绝对目录', '不会连接远端', '设置上游', '手动获取', '预览配置']) {
      expect(html).toContain(label)
    }
    expect(html).toMatch(/<input[^>]*id="add-remote-address"[^>]*autocomplete="off"/)
    expect(html).toMatch(/<button[^>]*type="submit"[^>]*disabled/)
    expect(html).not.toContain('确认添加')
    state.input.remote = 'origin'
    state.input.address = 'https://user@example.invalid/sample.git'
    /** 同时展示两个字段的独立纠正建议，不允许把错误延迟到写入阶段。 */
    const invalid = await render()
    expect(invalid).toContain('大小写不同也会冲突')
    expect(invalid).toContain('请移除 HTTP 账号')
    expect(invalid.match(/aria-invalid="true"/g)).toHaveLength(2)
    expect(invoke).not.toHaveBeenCalled()
  })

  it('预览页彻底卸载表单，只展示脱敏摘要和单独的确认按钮，返回修改恢复输入', async () => {
    /** 演练与真实窗口相同的编辑、预检、核对、返回过程。 */
    const { state, addRemote, render } = dialog()
    state.input.address = address
    vi.mocked(invoke).mockResolvedValueOnce(checked)
    await state.inspect()
    /** 所有标签、隐藏属性和文字都不得携带原始地址或令牌。 */
    const html = await render()
    for (const field of [checked.root, checked.remote, checked.endpoint, checked.fetchSpec, '返回修改', '确认添加']) {
      expect(html).toContain(field)
    }
    expect(html).toContain('data-phase="review"')
    expect(html).not.toMatch(/sample-user|private-team|secret-repo|禁止展示的令牌|<input|<form|type="submit"/)
    expect(html).toMatch(/<button[^>]*type="button"[^>]*>确认添加<\/button>/)
    state.back()
    expect(await render()).toContain(address)
    expect(addRemote).not.toHaveBeenCalled()
  })

  it('写入中不提供关闭、返回或重复确认，失败后界面不携带原始地址或后端异常', async () => {
    /** 等待中的工作台保存用于观察忙碌态。 */
    const { state, addRemote, render } = dialog()
    state.input.address = address
    vi.mocked(invoke).mockResolvedValueOnce(checked)
    await state.inspect()
    /** 控制本次写入拒绝的时机，避免依赖实际磁盘权限。 */
    let rejectWrite!: (error: Error) => void
    addRemote.mockReturnValueOnce(new Promise((_, reject) => { rejectWrite = reject }))
    /** 只明确提交一次。 */
    const writing = state.confirm()
    /** 检查忙碌时的完整 DOM，包括通用对话框自带的关闭控件。 */
    const saving = await render()
    expect(saving).toContain('正在核对并保存仓库配置')
    expect(saving).not.toMatch(/dialog-close|返回修改|确认添加|<input|secret-repo|禁止展示的令牌/)
    rejectWrite(new Error('权限不足 ' + address + ' 内部诊断'))
    await writing
    /** 写入已结束，只有发起新预览的表单可以再次操作。 */
    const failed = await render()
    expect(failed).toContain('读写权限')
    expect(failed).toContain('不会自动重试')
    expect(failed).not.toMatch(/确认添加|secret-repo|内部诊断/)
  })

  it('演示页使用固定只读样例，空版本可进入核对页但不能直接或间接写入', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    /** 演示数据已有 origin 和 backup，只允许显示预设的第三个名称。 */
    const { state, render, addRemote } = dialog(['origin', 'backup'])
    /** 两个输入均为只读，演示不应收集用户的真实仓库地址。 */
    const html = await render()
    expect(html).toContain('只读演示')
    expect(html).toContain(exampleAddress)
    expect(html.match(/<input[^>]*readonly/g)).toHaveLength(2)
    expect(state.canInspect.value).toBe(true)
    await state.inspect()
    /** 完整摘要可供检查，但最终按钮不可用。 */
    const sample = await render()
    expect(sample).toContain('+refs/heads/*:refs/remotes/mirror/*')
    expect(sample).toMatch(/<button[^>]*disabled[^>]*>确认添加/)
    expect(sample).not.toContain(exampleAddress)
    await state.confirm()
    expect(addRemote).not.toHaveBeenCalled()
    expect(invoke).not.toHaveBeenCalled()
  })
})
