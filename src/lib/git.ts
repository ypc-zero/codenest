import { invoke, isTauri } from '@tauri-apps/api/core'

/** 仅开发浏览器显式使用 ?previewGit=1 时展示隔离的样例；桌面和正式构建保持真实行为。 */
export const previewGit = import.meta.env.DEV && typeof window !== 'undefined' && !isTauri()
  && new URLSearchParams(window.location.search).get('previewGit') === '1'

/** 桌面端核验根目录和改动状态后，交给默认编辑器或资源管理器打开当前磁盘文件。 */
export async function openGitFile(projectId: string, root: string, path: string, reveal: boolean) {
  return invoke<void>('git_open_file', { projectId, root, path, reveal })
}

/** 文件相对于 HEAD、暂存区或工作目录的改动层。 */
export type GitLayer = 'staged' | 'unstaged' | 'untracked'

/** 一项文件改动。同一路径可以分别出现在已暂存和未暂存两层。 */
export interface GitChange {
  /** 相对于工作树根目录的当前路径。 */ path: string
  /** 重命名或复制前的路径，普通修改为空。 */ originalPath: string | null
  /** 选择差异基准所需的改动层。 */ layer: GitLayer
  /** Git 的单字符状态，如 M（修改）、D（删除）和 R（重命名）。 */ status: string
}

/** 仅在用户打开或刷新某个仓库时生成的状态。 */
export interface GitRepository {
  /** 本次读取的工作树根目录。 */ root: string
  /** 分支名称，分离 HEAD 时为提交短标识。 */ branch: string
  /** 区分普通分支、尚无首个提交和分离 HEAD。 */ headState: 'branch' | 'unborn' | 'detached'
  /** 已暂存、未暂存和未跟踪文件的独立记录。 */ changes: GitChange[]
  /** 绑定工作树与这次显示的 HEAD、暂存内容和文件状态，写入前由桌面端重新核对。 */ writeToken: string
}

/** 按需读取的单文件结果，大文件和二进制使用说明替代全文。 */
export interface GitDiff {
  /** 决定页面以补丁、纯文本或状态提示展示。 */ kind: 'patch' | 'text' | 'binary' | 'large' | 'notice'
  /** 补丁、文本预览或可直接展示的中文说明。 */ content: string
}

/** 按已保存项目标识读取本地仓库，浏览器预览沿用应用的桌面能力提示。 */
export async function loadGitRepository(projectId: string): Promise<GitRepository> {
  if (previewGit) return (await import('./gitPreview')).previewRepository()
  if (!isTauri()) throw new Error('请在 Windows 桌面应用中打开项目，查看本地 Git 仓库。')
  return invoke<GitRepository>('git_repository', { projectId })
}

/** 暂存补丁需核对列表版本，其他层传空值，按当前工作树内容读取。 */
export async function loadGitDiff(projectId: string, change: GitChange, expected: string | null): Promise<GitDiff> {
  if (previewGit) return change.layer === 'untracked'
    ? { kind: 'text', content: '# CodeNest\n\n本地项目与 Git 工作台' }
    : (await import('./gitPreview')).patch(change.layer === 'unstaged')
  return invoke<GitDiff>('git_file_diff', {
    projectId,
    layer: change.layer,
    path: change.path,
    originalPath: change.originalPath,
    expected,
  })
}

/** 仅调整所选文件的暂存状态。已暂存项退回工作区，其余项以当前文件内容加入暂存区。 */
export function setGitStaged(projectId: string, change: GitChange, expected: string): Promise<void> {
  return invoke('git_set_staged', { projectId, change, expected })
}

/** 提交只接受用户已核对的暂存区和身份版本。返回非空说明时提交已创建但索引需恢复。 */
export function commitGitStaged(projectId: string, expected: string, message: string, identityExpected: string): Promise<string | null> {
  return invoke('git_commit_staged', { projectId, expected, message, identityExpected })
}
