import { afterEach, describe, expect, it, vi } from 'vitest'
import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import * as workbench from '@/composables/useGitWorkbench'
import type { GitChange, GitMergeState } from '@/lib/git'
import type { Project } from '@/lib/types'
import GitWorkbench from './GitWorkbench.vue'

/** 只向工作台注入内存快照，测试不访问桌面数据或调用外部工具。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => false, invoke: vi.fn() }))
vi.mock('@/composables/useWorkspace', () => ({ defaultTool: () => null, launching: null }))

/** 虚构的打开项目，供改动页和顶栏共同使用。 */
const project: Project = {
  id: '合并测试', name: '合并测试', path: '测试工作树', alias: '', description: '', groupId: null, favorite: false,
  sourceIds: [], manual: true, available: true, createdAt: 0, updatedAt: 0, lastOpened: 0, editorId: null, terminalId: null,
}
/** 同一文件存在两层差异，核对列表及已选文件的暂存入口是否一并收起。 */
const changes: GitChange[] = [
  { path: '文档', originalPath: null, layer: 'staged', status: 'M' },
  { path: '文档', originalPath: null, layer: 'unstaged', status: 'M' },
]

/** 注入已读取的仓库状态，保留真实分组、空状态、差异标题栏与提交区域。 */
async function render(mergeState?: GitMergeState, files = changes) {
  /** 每例使用独立的工作台实例，跳过挂载时的异步仓库读取。 */
  const view = workbench.useGitWorkbench()
  view.repository.value = {
    root: project.path, branch: 'main', headState: 'branch', writeToken: '索引版本', changes: files, mergeState,
  }
  view.selected.value = files[0] ?? null
  vi.spyOn(workbench, 'useGitWorkbench').mockReturnValue({ ...view, open: vi.fn() })
  try {
    return await renderToString(h(GitWorkbench, { project, visible: true, active: true, tabPaths: [project.path] }))
  } finally {
    view.dispose()
  }
}

describe('改动页的合并现场', () => {
  afterEach(() => { vi.restoreAllMocks() })

  it.each([
    ['conflicted', '仍有未解决的冲突'],
    ['pendingCommit', '普通合并待提交'],
    ['other', '检测到其他 Git 操作'],
    ['unknown', '无法确认当前 Git 操作'],
  ] as const)('%s 只提示核对和保全，普通文件可继续查看', async (phase, title) => {
    /** 真实合并冲突仍须保留未解决分组，普通文件的两层差异不受影响。 */
    const files: GitChange[] = phase === 'conflicted'
      ? [...changes, { path: '冲突', originalPath: null, layer: 'unstaged', status: 'U' }] : changes
    /** 同时核查提示、文件列表、已选文件标题栏与快捷提交入口。 */
    const html = await render({ phase }, files)
    expect(html).toContain(title)
    expect(html).toContain('先备份操作期间的改动')
    expect(html).toContain('无法保证恢复原状')
    expect(html).toContain('git status')
    expect(html).not.toContain('核对备份')
    expect(html).toContain('部分暂存')
    expect(html).not.toMatch(/class="stage-btn"|取消暂存|class="commit-bar"|git merge --abort/)
    if (phase === 'conflicted') expect(html).toContain('aria-label="未解决"')
    if (phase === 'other' || phase === 'unknown') expect(html).not.toContain('普通合并')
  })

  it.each([true, false])('有待核对的合并备份时保全编辑并禁止普通写入，有差异 %s', async changed => {
    /** 即便本次操作没有文件净变化，备份仍需用户核对。 */
    const html = await render({ phase: 'recovery' }, changed ? changes : [])
    expect(html).toContain('CodeNest 有待核对的合并备份 · 改动只读')
    expect(html).toContain('先保全当前编辑')
    expect(html).toContain('工作树管理目录')
    expect(html).toContain('codenest-merge-recovery')
    expect(html).toContain('不要直接重试合并或提交')
    expect(html).toContain('aria-haspopup="dialog"')
    expect(html).toContain('核对备份')
    expect(html).not.toMatch(/class="stage-btn"|取消暂存|class="commit-bar"|工作区干净/)
  })

  it('没有文件差异时仍提示待提交，避免误报工作区干净', async () => {
    /** 合并结果等于当前侧时，Git 可以没有任何路径记录。 */
    const html = await render({ phase: 'pendingCommit' }, [])
    expect(html).toContain('普通合并待提交')
    expect(html).toContain('当前没有文件差异')
    expect(html).not.toContain('工作区干净')
  })

  it('没有操作标记时维持原来的暂存和提交界面', async () => {
    /** 普通仓库既不展示恢复提示，也不丢失原来的写入入口。 */
    const html = await render()
    expect(html).not.toContain('merge-notice')
    expect(html).toContain('aria-label="暂存 文档"')
    expect(html).toContain('aria-label="取消暂存 文档"')
    expect(html).toContain('class="commit-bar"')
  })
})
