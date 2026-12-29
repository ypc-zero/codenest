import { beforeEach, describe, expect, it, vi } from 'vitest'
import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { invoke } from '@tauri-apps/api/core'
import { useGitClone } from '@/composables/useGitClone'
import { data, scan } from '@/composables/useWorkspace'
import type { ClonePreview, CloneResult } from '@/lib/gitClone'
import { previewData } from '@/lib/preview'
import CommandPalette from './CommandPalette.vue'
import GitCloneDialog from './GitCloneDialog.vue'
import ProjectList from './ProjectList.vue'

/** 仅替换桌面命令，组件仍使用真实的预检、取消和清单队列。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))
/** 服务器渲染没有浏览器的 body 挂载点，保留弹窗内容以便检查真实的无障碍标记和中文文案。 */
vi.mock('reka-ui', async original => {
  /** 复用 Vue 的插槽渲染，避免把对话框组件本身替换成测试占位内容。 */
  const { defineComponent } = await import('vue')
  /** 仅在原地展开传送层，其他行为由真实组件提供。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

/** 故意使用应隐藏的仓库路径，确认页只能看到来源摘要。 */
const address = 'ssh://git@git.example.com/team/private-location.git'
/** 实际目录与原地址名称不同，避免遗漏后端返回的最终路径。 */
const preview: ClonePreview = {
  endpoint: 'SSH · git.example.com', parent: 'D:\\工作区', folder: '新项目',
  target: 'D:\\工作区\\新项目', token: '不得显示的令牌',
}

/** 在多个步骤中渲染同一控制器，检查页面切换不会混入上一步的内容。 */
function render(state: ReturnType<typeof useGitClone>) {
  return renderToString(h(GitCloneDialog, { state }))
}

/** 从填写原始输入到取得本机检查结果，使用与实际对话框一致的调用路径。 */
async function review() {
  /** 单次预览独有的草稿，父目录保留与实际结果不同的原始拼写。 */
  const state = useGitClone()
  Object.assign(state.input, { address, parent: 'D:/工作区/.', folder: '新项目' })
  vi.mocked(invoke).mockResolvedValueOnce(preview)
  await state.inspect()
  return state
}

beforeEach(() => {
  vi.resetAllMocks()
  data.value = { ...previewData(), projects: [] }
  scan.value.running = false
})

describe('克隆仓库入口和弹窗', () => {
  it('工具栏、空清单和命令面板都能找到克隆，仍可单独添加已有项目', async () => {
    /** 空项目工作区同时展示工具栏与首次添加操作。 */
    const list = await renderToString(h(ProjectList, { view: 'all' }))
    expect(list.match(/aria-label="克隆仓库"/g)).toHaveLength(2)
    expect(list).toContain('aria-label="添加项目"')
    expect(list).toContain('>添加项目</button>')
    /** 命令面板默认入口也要保留原有命令。 */
    const commands = await renderToString(h(CommandPalette, { initial: '' }))
    for (const label of ['添加项目', '克隆仓库', '刷新全部来源', '新建分组', '打开设置']) expect(commands).toContain(label)
    for (const initial of ['>克隆', 'git clone']) {
      /** 用中文或 Git 命令检索都应直接命中同一入口。 */
      const matched = await renderToString(h(CommandPalette, { initial }))
      expect(matched).toContain('克隆仓库')
      expect(matched).not.toContain('添加项目')
    }
    expect(invoke).not.toHaveBeenCalled()
  })

  it('首次只提供预览，确认页只展示脱敏来源和实际目标，扫描期间禁用确认', async () => {
    /** 初次进入没有任何原生操作，地址输入也不应启用历史补全。 */
    const edit = await render(useGitClone())
    for (const text of ['仓库地址', '父目录', '选择父目录', '文件夹名', '预览克隆', 'autocomplete="off"', 'git@host:owner/repo.git']) {
      expect(edit).toContain(text)
    }
    expect(edit).not.toContain('确认克隆')
    expect(invoke).not.toHaveBeenCalled()
    /** 保持预检返回的目标，验证后台条件变化只影响确认操作。 */
    const state = await review()
    /** 检查最终渲染的整段内容，避免令牌被绑定到隐藏属性。 */
    const html = await render(state)
    for (const text of [preview.endpoint, preview.parent, preview.folder, preview.target, '默认分支', '不递归克隆子模块',
      '不覆盖', '不会启动编辑器', '可信仓库', '不会联网', '返回修改', '确认克隆']) expect(html).toContain(text)
    expect(html).not.toContain(address)
    expect(html).not.toContain(preview.token)
    expect(html).not.toContain('clone-address')
    scan.value.running = true
    /** 后台扫描开始时，即使预览有效也必须明确说明阻塞原因。 */
    const blocked = await render(state)
    expect(blocked).toContain('正在扫描项目')
    expect(blocked).toMatch(/<button[^>]*disabled[^>]*>确认克隆/)
    expect(invoke).toHaveBeenCalledOnce()
  })

  it('执行期间只保留取消入口，超时后返回表单并隐藏原始异常', async () => {
    /** 手动控制原生结果返回顺序，让取消与超时交错发生。 */
    let fail!: (reason: Error) => void
    /** 从预览就绪切换到真实的等待状态。 */
    const state = await review()
    vi.mocked(invoke).mockReturnValueOnce(new Promise((_, reject) => { fail = reject })).mockResolvedValueOnce(true)
    /** 保持写入中的弹窗，确认关闭按钮和二次确认都已卸载。 */
    const writing = state.confirm()
    await Promise.resolve()
    /** 传输中的对话框应移除所有关闭和重复确认入口。 */
    const running = await render(state)
    expect(running).toContain('取消克隆')
    expect(running).not.toMatch(/dialog-close|确认克隆|返回修改/)
    await state.cancel()
    expect(await render(state)).toContain('已申请取消')
    fail(new Error('超时 D:/secret'))
    await writing
    /** 保留可编辑的原始地址，但不把错误中的内部路径插入界面。 */
    const edit = await render(state)
    expect(edit).toContain(address)
    expect(edit).toContain('超时')
    expect(edit).toContain('预览克隆')
    expect(edit).not.toMatch(/D:\/secret|确认克隆/)
  })

  it.each([true, false])('清单新增为 %s 时均提供定位与显式打开 Git 工作台，不自动启动其他命令', async created => {
    /** 新建和命中已有记录都使用后端返回的稳定标识。 */
    const state = await review()
    /** 用隔离演示快照模拟已入库的项目。 */
    const snapshot = previewData()
    /** 桌面一次返回实际位置、清单和用于导航的项目编号。 */
    const result: CloneResult = {
      target: preview.target, added: { snapshot, projectId: snapshot.projects[0].id, created }, warning: null,
    }
    vi.mocked(invoke).mockResolvedValueOnce(result)
    await state.confirm()
    /** 完成页只允许显式导航，不能再提交同一克隆。 */
    const html = await render(state)
    for (const text of ['克隆完成', result.target, '定位项目', '打开 Git 工作台', created ? '已加入本机清单' : '已在本机清单']) {
      expect(html).toContain(text)
    }
    expect(html).not.toMatch(/确认克隆|预览克隆|手动添加/)
    expect(invoke).toHaveBeenCalledTimes(2)
  })

  it('已落盘但未入库时显示实际位置、原生警告和手动添加，不提供重复克隆入口', async () => {
    /** 进入已完成本机检查的二次确认界面。 */
    const state = await review()
    /** 本次真实落盘路径与预览路径不同，必须优先提供原生最终位置。 */
    const completed = { target: 'D:\\保留的目录', added: null, warning: '本机清单暂时不可写。' }
    vi.mocked(invoke).mockResolvedValueOnce(completed)
    await state.confirm()
    /** 未入库没有稳定标识，不能跳转工作台或重新执行已成功的克隆。 */
    const html = await render(state)
    for (const text of ['克隆完成', '目录已保留', completed.target, completed.warning, '手动添加']) expect(html).toContain(text)
    expect(html).not.toMatch(/定位项目|打开 Git 工作台|确认克隆|预览克隆/)
    expect(invoke).toHaveBeenCalledTimes(2)
  })
})
