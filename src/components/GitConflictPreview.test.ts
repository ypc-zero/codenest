import { afterEach, describe, expect, it, vi } from 'vitest'
import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import * as workbench from '@/composables/useGitWorkbench'
import type { GitChange, GitConflictDetail, GitConflictStage, GitDiff } from '@/lib/git'
import type { Project } from '@/lib/types'
import GitConflictPreview from './GitConflictPreview.vue'
import GitWorkbench from './GitWorkbench.vue'

/** 工作台仅渲染虚构项目，拒绝所有真实桌面调用和工具启动。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => false, invoke: vi.fn() }))
vi.mock('@/composables/useWorkspace', () => ({ defaultTool: () => null, launching: null }))

/** 一份无可显示组合差异的结果，用于检查优先展示哪些索引版本。 */
const notice: GitDiff = { kind: 'notice', content: '当前没有可显示的组合差异。' }
/** 构造独立的索引槽位，允许明确区分无槽位、空文件、二进制与文本。 */
function stage(number: GitConflictStage['stage'], content: string | GitDiff): GitConflictStage {
  return {
    stage: number, mode: '100644', oid: String(number).repeat(64),
    preview: typeof content === 'string' ? { kind: 'text', content } : content,
  }
}

/** 每次渲染使用独立详情，不根据两位状态猜测索引中存在的内容。 */
function detail(overrides: Partial<GitConflictDetail> = {}): GitConflictDetail {
  return {
    path: '文档/说明.md', code: 'UU', stages: [stage(1, '基底文本'), stage(2, '第二侧'), stage(3, '第三侧')],
    working: notice, renames: [], renameNote: null, ...overrides,
  }
}

/** 服务端渲染真实组件和 GitDiffPreview，不解析文件内容中的标签。 */
function render(overrides: Partial<GitConflictDetail> = {}) {
  return renderToString(h(GitConflictPreview, { projectId: '演示', expected: '列表版本', detail: detail(overrides) }))
}

describe('冲突预览版本与说明', () => {
  it.each(['UU', 'AA'] as const)('%s 仅显式开放的无草稿文本可检查还原，组合差异为空也可用', async code => {
    /** 通过工作台属性模拟普通合并现场，独立渲染默认只读。 */
    const props = { projectId: '临时项目', expected: '列表', writable: true }
    /** 不能因标记消失即承诺存在备份，也不能直接确认。 */
    const file = detail({ code, draft: null, stages: [stage(2, ''), stage(3, '乙')] })
    const html = await renderToString(h(GitConflictPreview, { ...props, detail: file }))
    expect(html).toContain('检查并还原写回前原件')
    expect(html).not.toMatch(/确认还原原件|查看写回差异/)
    for (const overrides of [
      { writable: false }, { expected: '' }, { detail: detail({ code: 'DU' }) },
      { detail: detail({ working: { kind: 'binary', content: '不可用' } }) },
      { detail: detail({ stages: [stage(2, ''), stage(3, { kind: 'large', content: '超限' })] }) },
      { detail: detail({ draft: { token: '原文版本', blocks: [{ line: 1, before: '', first: '', second: '乙', base: null }], tail: '' } }) },
    ]) {
      expect(await renderToString(h(GitConflictPreview, { ...props, detail: file, ...overrides }))).not.toContain('data-conflict-review')
    }
  })

  it('逐块试选只展示当前块，转义原文并区分空基底与缺失基底，保留阶段入口', async () => {
    /** 首块的上半段为空，第二块在导航前不渲染。 */
    const first = { line: 4, before: '未核对前缀', first: '', second: '<script>内容</script>', base: '' }
    /** 只有带有效快照的详情允许进入试选，不提前输出完整文件。 */
    const html = await render({ draft: {
      token: '内部快照', blocks: [first, { ...first, line: 12, second: '下一块内容' }], tail: '未核对后缀',
    } })
    expect(html).toContain('aria-pressed="true" data-source="draft"')
    expect(html.match(/data-source="[123]"/g)).toHaveLength(3)
    expect(html).toContain('1 / 2 · 第 4 行')
    expect(html).toContain('待选 2')
    expect(html).toMatch(/disabled[^>]*>\s*预览完整结果/)
    expect(html).toContain('&lt;script&gt;内容&lt;/script&gt;')
    expect(html.match(/空段/g)).toHaveLength(2)
    expect(html).toContain('data-choice="base"')
    expect(html).not.toMatch(/内部快照|未核对|下一块内容|aria-label="完整结果"/)
    /** 无标记基底时，即使阶段 1 存在也不能生成试选基底。 */
    const without = await render({ draft: { token: '单块', blocks: [{ ...first, base: null }], tail: '' } })
    expect(without).not.toContain('data-choice="base"')
  })

  it('逐块试选不可用时显示后端原始说明，保留原有阶段预览', async () => {
    /** 受限路径仍可查看索引已有内容。 */
    const html = await render({ draft: null, draftNote: '无法辨认 <标记>。' })
    expect(html).toContain('无法辨认 &lt;标记&gt;。')
    expect(html).not.toContain('data-source="draft"')
    expect(html).toContain('第二侧')
  })

  it.each([
    ['UU', '两侧都修改', [1, 2, 3]], ['AA', '两侧都新增', [2, 3]], ['DD', '两侧都删除', [1]],
    ['AU', '仅第 2 阶段新增', [2]], ['UA', '仅第 3 阶段新增', [3]],
    ['UD', '第 2 阶段修改，第 3 阶段删除', [1, 2]], ['DU', '第 2 阶段删除，第 3 阶段修改', [1, 3]],
  ] as const)('%s 说明两侧变化，仅渲染真实存在的阶段', async (code, explanation, numbers) => {
    /** 以编号构造离散记录，防止数组下标被当作阶段号。 */
    const stages = numbers.map(number => stage(number, '阶段 ' + number))
    /** 可读的索引版本优先于无组合差异的提示。 */
    const html = await render({ code, stages })
    expect(html).toContain(code)
    expect(html).toContain(explanation)
    expect(html).toContain('工作区差异')
    expect(html).toContain('不固定对应本地和远端')
    expect(html).toContain('变基时')
    expect(html).toContain('正在重放的提交')
    expect(html).not.toContain('空文件')
    expect(html).not.toContain('暂存')
    expect(html).not.toContain('没有改名')
    expect(html.match(/data-source="[123]"/g)).toEqual(numbers.map(number => 'data-source="' + number + '"'))
    expect(html).toContain('阶段 ' + (numbers.find(number => number !== 1) ?? 1))
  })

  it('优先展示工作区组合差异，转义内容和改名路径，保留部分核实的说明', async () => {
    /** 组合补丁的多列前缀和冲突标记必须保持原文。 */
    const html = await render({
      working: { kind: 'patch', content: '@@@ -1 -1 +1 @@@\n++<<<<<<< HEAD\n++<script>原文</script>' },
      renames: [
        { stage: 2, from: '旧<甲>.md', to: '文档/说明.md' },
        { stage: 3, from: '文档/说明.md', to: '新&乙.md' },
      ],
      renameNote: '另有历史无法核实。',
    })
    expect(html).toContain('aria-pressed="true" data-source="working"')
    expect(html).toContain('前两列分别对照第 2、3 阶段')
    expect(html).toContain('++&lt;&lt;&lt;&lt;&lt;&lt;&lt; HEAD')
    expect(html).toContain('&lt;script&gt;原文&lt;/script&gt;')
    expect(html).toContain('第 2 阶段改名')
    expect(html).toContain('旧&lt;甲&gt;.md')
    expect(html).toContain('第 3 阶段改名')
    expect(html).toContain('新&amp;乙.md')
    expect(html).toContain('另有历史无法核实。')
    expect(html).not.toContain('基底文本')
    expect(html).not.toContain('第二侧')
  })

  it('不把空文件当缺失，另一侧有内容则先看另一侧，完整对象标识仍可核对', async () => {
    /** 两侧新增时没有共同基底，第 2 阶段确有一个空文件。 */
    const both = await render({ code: 'AA', stages: [stage(2, ''), stage(3, '有效内容')] })
    expect(both).toContain('aria-pressed="true" data-source="3"')
    expect(both).toContain('有效内容')
    expect(both).toContain('文件模式 100644 · 对象 ' + '3'.repeat(64))
    expect(both).not.toContain('共同基底')
    /** 同样的空文件若是唯一存在的版本，应明确说明为空。 */
    const empty = await render({ code: 'AU', stages: [stage(2, '')] })
    expect(empty).toContain('这是一个空文件。')
    expect(empty).not.toContain('data-source="3"')
  })

  it('修改删除时先展示保留下来的空文件或受限版本，不能用旧基底填充', async () => {
    /** 第 3 阶段已删除，当前侧将内容清空；基底仍保留旧正文。 */
    const empty = await render({ code: 'UD', stages: [stage(1, '之前的内容'), stage(2, '')] })
    expect(empty).toContain('aria-pressed="true" data-source="2"')
    expect(empty).toContain('这是一个空文件。')
    expect(empty).not.toContain('之前的内容')
    /** 反向场景保留的是超限文件，仍能切回基底，但不默认预览基底。 */
    const large = await render({ code: 'DU', stages: [
      stage(1, '之前的内容'), stage(3, { kind: 'large', content: '超过预览上限' }),
    ] })
    expect(large).toContain('aria-pressed="true" data-source="3"')
    expect(large).toContain('超过预览上限')
    expect(large).toContain('共同基底')
    expect(large).not.toContain('之前的内容')
  })

  it.each(['binary', 'text', 'patch'] as const)('二进制或含空字节的 %s 只渲染提示', async kind => {
    /** 即使错误地带回字节，也不能把它放入代码块或提示中。 */
    const binary: GitDiff = { kind, content: kind === 'binary' ? '不应显示的字节' : '不应显示的字节\0内容' }
    /** 工作区及索引都没有可读的文本。 */
    const html = await render({ working: binary, stages: [stage(2, binary), stage(3, binary)] })
    expect(html).toContain('二进制文件')
    expect(html).toContain('非 UTF-8 文本')
    expect(html).not.toContain('不应显示的字节')
    expect(html).not.toContain('<pre')
  })

  it('超限和无法核实的改名原样给出原因，不虚构基底或推断没有改名', async () => {
    /** 只有中文提示时，保留工作区入口和具体限制。 */
    const html = await render({
      code: 'UA', stages: [stage(3, notice)],
      working: { kind: 'large', content: '文件超出预览上限。' }, renameNote: '缺少可供核实的历史。',
    })
    expect(html).toContain('文件超出预览上限。')
    expect(html).toContain('缺少可供核实的历史。')
    expect(html).not.toContain('共同基底')
    expect(html).not.toContain('没有改名')
  })

  it('工作区只有提示且索引仅有二进制时优先说明具体原因，仍保留工作区入口', async () => {
    /** 侧面内容受限时，不把无差异提示当成文件内容。 */
    const html = await render({ code: 'AU', stages: [stage(2, { kind: 'binary', content: '原始字节' })] })
    expect(html).toContain('二进制文件')
    expect(html).toContain('aria-pressed="true" data-source="2"')
    expect(html).toContain('工作区差异')
    expect(html).not.toContain('原始字节')
  })
})

describe('改动页中的未解决分组', () => {
  /** 数据只存在于内存，项目路径不会用于任何文件操作。 */
  const project: Project = {
    id: '冲突样本', name: '冲突样本', path: '演示工作树', alias: '', description: '', groupId: null, favorite: false,
    sourceIds: [], manual: true, available: true, createdAt: 0, updatedAt: 0, lastOpened: 0, editorId: null, terminalId: null,
  }
  afterEach(() => { vi.restoreAllMocks() })

  it('未解决组优先且独立限量，普通部分暂存仍显示两层，冲突没有暂存操作且提交禁用', async () => {
    /** 每种列表都超过一批，验证冲突不会挤占普通未暂存配额。 */
    const ordinary: GitChange[] = Array.from({ length: 102 }, (_, index) => ({
      path: '普通-' + index, layer: 'unstaged', originalPath: null, status: 'M',
    }))
    /** 原始记录放在普通文件之后，界面仍须排在最前。 */
    const conflicts = ordinary.slice(0, 101).map((change, index) => ({ ...change, path: '冲突-' + index, status: 'U' }))
    /** 跳过挂载时的仓库加载，只把手工构造的快照交给真实工作台模板。 */
    const view = workbench.useGitWorkbench()
    view.repository.value = {
      root: project.path, branch: 'main', headState: 'branch', writeToken: '只读版本',
      changes: [{ ...ordinary[0], layer: 'staged' }, ...ordinary, ...conflicts, { ...conflicts[0] }],
    }
    view.selected.value = conflicts[0]
    view.conflict.value = detail({ path: conflicts[0].path })
    vi.spyOn(workbench, 'useGitWorkbench').mockReturnValue({ ...view, open: vi.fn() })
    /** 真实分组、详情、工具栏和提交按钮的服务端渲染结果。 */
    const html = await renderToString(h(GitWorkbench, { project, visible: true, active: true, tabPaths: [project.path] }))
    expect(html.indexOf('aria-label="未解决"')).toBeLessThan(html.indexOf('aria-label="已暂存"'))
    expect(html).toContain('改动 203')
    expect(html).toMatch(/未解决<span[^>]*>101<\/span>/)
    expect(html).toMatch(/未暂存<span[^>]*>102<\/span>/)
    expect(html.match(/class="st-chip U"/g)).toHaveLength(100)
    expect(html).toContain('再显示 1 个文件')
    expect(html).toContain('再显示 2 个文件')
    expect(html).toContain('普通-99')
    expect(html).not.toContain('普通-100')
    expect(html).not.toContain('冲突-100')
    expect(html).not.toContain('aria-label="暂存 冲突-')
    expect(html).toContain('aria-label="暂存 普通-0"')
    expect(html).toContain('aria-label="取消暂存 普通-0"')
    expect(html).toContain('aria-label="冲突详情"')
    expect(html).toContain('请先处理冲突')
    expect(html).toMatch(/type="submit"[^>]*disabled/)
    view.dispose()
  })
})
