import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, h, nextTick, ref } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { useGitLinkUpstream } from '@/composables/useGitLinkUpstream'
import type { GitRepository } from '@/lib/git'
import type { LinkPreview, LinkRequest } from '@/lib/gitLinkUpstream'
import GitLinkUpstreamDialog from './GitLinkUpstreamDialog.vue'

/** 只替换桌面边界，组件和控制器使用实际命令封装，不触及任何仓库。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))
/** 服务端没有 Portal 挂载点，将内容留在原位，保留真正的对话框及表单语义。 */
vi.mock('reka-ui', async original => {
  /** 使用与模板相同的 Vue 实例渲染真实插槽。 */
  const { defineComponent } = await import('vue')
  /** 仅阻止传送节点，标题、说明、原生单选框和按钮仍由真实模板生成。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

/** 用路径中的特殊字符和较长层级名验证工作树内容按纯文本渲染。 */
const repository: GitRepository = {
  root: 'D:/工作树/设计&研发', branch: 'feature/本地', headState: 'branch', writeToken: '不应显示的索引版本', changes: [],
}
/** 非同名上游和两端完整 SHA-256 编号应在预览和确认中完全一致。 */
const preview: LinkPreview = {
  root: repository.root, branch: repository.branch, remote: '团队/镜像', remoteBranch: 'release/测试',
  upstream: '团队/镜像/release/测试', head: '12'.repeat(32), target: 'ab'.repeat(32),
  ahead: 7, behind: 12, token: '不应显示的关联令牌',
}
/** 所有渲染样例各用独立的响应式作用域，结束后清理监听。 */
const cleanups: Array<() => void> = []

/** 将当前标签状态交给真实弹窗，允许在每个交互步骤重新检查待渲染的内容。 */
function mount() {
  /** 弹窗打开和关闭均由控制器管理。 */
  const scope = effectScope()
  /** 只有点击最终确认才允许进入这个不接触磁盘的写入代理。 */
  const linkUpstream = vi.fn<(request: LinkRequest) => Promise<void>>().mockResolvedValue(undefined)
  /** 固定多个远端以覆盖初始空选择。 */
  const state = scope.run(() => useGitLinkUpstream({
    projectId: () => '甲', active: () => true, repository: ref(repository), revision: ref(0), updating: ref(false),
    remotes: ref(['origin', preview.remote]), linkUpstream, restoreFocus: vi.fn(),
  }))!
  cleanups.push(() => scope.stop())
  state.open()
  /** 服务端渲染检查真实组件生成的 HTML，不拼装替代模板。 */
  const render = () => renderToString(h(GitLinkUpstreamDialog, { state }))
  return { state, render, linkUpstream }
}

describe('关联已有上游弹窗', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(isTauri).mockReturnValue(true)
  })
  afterEach(() => {
    for (const cleanup of cleanups.splice(0)) cleanup()
    vi.unstubAllGlobals()
    vi.resetModules()
  })

  it('明确区分未选远端、没有跟踪分支和搜索无匹配，空列表只提示先获取', async () => {
    /** 本机没有记录时不提供会触发联网的按钮。 */
    const { state, render } = mount()
    /** 没有预选值的多远端不能默认为 origin。 */
    const first = await render()
    expect(first).toContain('请选择远端')
    expect(first).toContain('本机已有的跟踪记录')
    expect(first).toMatch(/<button[^>]*disabled[^>]*>核对关联/)
    expect(invoke).not.toHaveBeenCalled()
    vi.mocked(invoke).mockResolvedValueOnce([]).mockResolvedValueOnce(['main'])
    await state.chooseRemote('origin')
    /** 空清单说明需在远端菜单先获取，本弹窗不会直接传输。 */
    const empty = await render()
    expect(empty).toContain('请先在远端菜单中获取')
    expect(empty).not.toMatch(/<button[^>]*>[^<]*获取/)
    await state.chooseRemote(preview.remote)
    state.search.value = 'other'
    expect(await render()).toContain('没有匹配的分支')
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['git_upstream_choices', 'git_upstream_choices'])
  })

  it('上百个候选分批显示，输入中文可命中末尾分支，唯一结果仍待用户选择', async () => {
    /** 检索全量候选与渲染可见的第一批彼此独立。 */
    const { state, render } = mount()
    vi.mocked(invoke).mockResolvedValueOnce([...Array.from({ length: 320 }, (_, index) => 'fix/' + index), preview.remoteBranch])
    await state.chooseRemote(preview.remote)
    /** 首次只渲染一批原生单选框，不能为全部名称创建控件。 */
    const first = await render()
    expect(first.match(/type="radio"/g)).toHaveLength(60)
    expect(first).toContain('再显示 60 个分支')
    expect(first).not.toContain(preview.remoteBranch)
    state.search.value = '测试'
    /** 只过滤候选，不会自动选中、预览或提交。 */
    const result = await render()
    expect(result.match(/type="radio"/g)).toHaveLength(1)
    expect(result).toContain(preview.remoteBranch)
    expect(result).not.toMatch(/type="radio"[^>]*checked/)
    expect(invoke).toHaveBeenCalledOnce()
  })

  it('预览与确认完整展示两端、计数和离线范围，写入进度不提供可用的取消或重复确认', async () => {
    /** 以独立控制器作为唯一 prop，模拟真实入口对接。 */
    const { state, render, linkUpstream } = mount()
    vi.mocked(invoke).mockResolvedValueOnce([preview.remoteBranch]).mockResolvedValueOnce(preview)
    await state.chooseRemote(preview.remote)
    await state.chooseBranch(preview.remoteBranch)
    /** 核对入口和最终写按钮分属两个页面。 */
    const before = await render()
    expect(before).toContain('核对关联…')
    expect(before).not.toContain('确认关联')
    state.review()
    /** 确认时移除可改变目标的控件，同时拆出实际远端名与分支短名供核对。 */
    const final = await render()
    expect(final).toContain('确认关联上游')
    expect(final).toContain('返回预览')
    expect(final).not.toMatch(/<select|type="radio"|type="search"/)
    for (const html of [before, final]) {
      for (const text of ['设计&amp;研发', preview.branch, preview.upstream, preview.head, preview.target, '领先 7 个提交',
        '落后 12 个提交', '不会获取或推送', '只修改本机仓库配置', '不同步提交', '不改变暂存区或工作树文件']) {
        expect(html).toContain(text)
      }
      expect(html).not.toContain(preview.token)
      expect(html).not.toContain(repository.writeToken)
    }
    expect(linkUpstream).not.toHaveBeenCalled()
    /** 等待明确结束后才能离开忙碌页面。 */
    let finish!: () => void
    linkUpstream.mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve }))
    /** 在任务未完成时真实渲染一次进度及所有操作按钮。 */
    const writing = state.confirm()
    state.close()
    /** 关闭、返回和确认全部禁用，不能用取消文案暗示已撤销操作。 */
    const progress = await render()
    expect(progress).toContain('正在复核并写入')
    expect(progress).not.toContain('取消')
    expect(progress.match(/<button[^>]*disabled/g)).toHaveLength(3)
    finish()
    await writing
    expect(state.opened.value).toBe(false)
    expect(linkUpstream).toHaveBeenCalledOnce()
  })

  it('异常作为纯文本保留，旧确认和令牌从模板中移除', async () => {
    /** 异常信息可能包含需要转义的特殊字符。 */
    const { state, render, linkUpstream } = mount()
    vi.mocked(invoke).mockResolvedValueOnce([preview.remoteBranch]).mockResolvedValueOnce(preview)
    await state.chooseRemote(preview.remote)
    await state.chooseBranch(preview.remoteBranch)
    state.review()
    linkUpstream.mockRejectedValueOnce('配置已变化 <请重读>')
    await state.confirm()
    /** 错误页只能关闭或手动重新读取。 */
    const html = await render()
    expect(html).toContain('role="alert"')
    expect(html).toContain('配置已变化 &lt;请重读&gt;')
    expect(html).toContain('重新读取')
    expect(html).not.toContain(preview.target)
    expect(html).not.toContain('确认关联')
  })

  it('浏览器演示可完整核对已有上游，确认按钮不可用，控制器也拒绝写入', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    // Reka 的键盘和焦点监听需要真实的事件目标，保留 Node 内建监听语义而不创建浏览器。
    vi.stubGlobal('window', Object.assign(new EventTarget(), { location: { search: '?previewGit=1&setup=publish' } }))
    vi.resetModules()
    /** 从同一次开发开关下加载组件、控制器和本地跟踪样例，演示工作树没有写入版本。 */
    const [dialog, controller, sample] = await Promise.all([
      import('./GitLinkUpstreamDialog.vue'), import('@/composables/useGitLinkUpstream'), import('@/lib/gitPreview'),
    ])
    /** 独立管理演示监听，不影响其他测试的桌面环境。 */
    const scope = effectScope()
    /** 即使外部提供了写入回调，浏览器也没有调用它的权限。 */
    const linkUpstream = vi.fn()
    /** 使用与工作台相同的空索引版本和多远端名单。 */
    const state = scope.run(() => controller.useGitLinkUpstream({
      projectId: () => '演示', active: () => true, repository: ref(sample.previewRepository()), revision: ref(0),
      updating: ref(false), remotes: ref(sample.previewTracking().remotes), linkUpstream, restoreFocus: vi.fn(),
    }))!
    cleanups.push(() => scope.stop())
    state.open('origin')
    await nextTick()
    await state.chooseBranch('feature/测试')
    state.review()
    /** 真实确认页仍显示完整上游，但最终操作不开放。 */
    const html = await renderToString(h(dialog.default, { state }))
    expect(html).toContain('浏览器仅供预览')
    expect(html).toContain('origin/feature/测试')
    expect(html).toMatch(/<button[^>]*primary[^>]*disabled/)
    await state.confirm()
    expect(invoke).not.toHaveBeenCalled()
    expect(linkUpstream).not.toHaveBeenCalled()
  })
})
