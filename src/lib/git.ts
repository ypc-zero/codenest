import { invoke, isTauri } from '@tauri-apps/api/core'

/** 仅开发浏览器显式使用 ?previewGit=1 时展示隔离的样例；桌面和正式构建保持真实行为。 */
export const previewGit = import.meta.env.DEV && typeof window !== 'undefined' && !isTauri()
  && new URLSearchParams(window.location.search).get('previewGit') === '1'
/** 只给显式选择冲突场景的开发浏览器加载样本，普通预览和其他场景沿用原仓库。 */
const previewConflict = previewGit && new URLSearchParams(window.location.search).get('setup') === 'conflict'

/** 桌面端核验根目录和改动状态后，交给默认编辑器或资源管理器打开当前磁盘文件。 */
export async function openGitFile(projectId: string, root: string, path: string, reveal: boolean, toolId?: string) {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中打开工作区文件。')
  // 指定编辑器只传设置标识，启动参数和可执行文件均由桌面端校验。定位沿用原有协议。
  return invoke<void>('git_open_file', { projectId, root, path, reveal, ...(!reveal && toolId ? { toolId } : {}) })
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

/** 工作树操作的只读分类，不包含合并说明、对象标识或任何写入授权。 */
export interface GitMergeState {
  /** conflicted 仍有未合并路径，pendingCommit 仅指索引已无冲突，recovery 有待核对的合并备份，other 为其他操作，unknown 表示证据不足。 */
  phase: 'conflicted' | 'pendingCommit' | 'recovery' | 'other' | 'unknown'
}

/** 仅在用户打开或刷新某个仓库时生成的状态。 */
export interface GitRepository {
  /** 当前应用产生且索引仍匹配的搁置冲突可以单独复核。 */ stashConflict?: boolean
  /** 本次读取的工作树根目录。 */ root: string
  /** 分支名称，分离 HEAD 时为提交短标识。 */ branch: string
  /** 区分普通分支、尚无首个提交和分离 HEAD。 */ headState: 'branch' | 'unborn' | 'detached'
  /** 已暂存、未暂存和未跟踪文件的独立记录。 */ changes: GitChange[]
  /** 当前工作树有未结束的操作或无法确认的现场时返回，普通仓库省略。 */ mergeState?: GitMergeState
  /** 绑定工作树与这次显示的 HEAD、暂存内容和文件状态，写入前由桌面端重新核对。 */ writeToken: string
}

/** 按需读取的单文件结果，大文件和二进制使用说明替代全文。 */
export interface GitDiff {
  /** 决定页面以补丁、纯文本或状态提示展示。 */ kind: 'patch' | 'text' | 'binary' | 'large' | 'notice'
  /** 补丁、文本预览或可直接展示的中文说明。 */ content: string
}

/** 冲突索引中实际存在的一个版本。缺失版本不会产生记录，空文件仍有自己的对象标识。 */
export interface GitConflictStage {
  /** 1 为共同基底，2 和 3 为本次 Git 操作的两侧。 */ stage: 1 | 2 | 3
  /** 索引记录的八进制文件模式，保留原始字符串。 */ mode: string
  /** 完整 Git 对象标识，界面可缩略展示。 */ oid: string
  /** 该阶段的内容或无法预览的原因。 */ preview: GitDiff
}

/** 经历史核实、与所选路径有关的单侧改名。 */
export interface GitConflictRename {
  /** 发生改名的索引侧，不能据此认定本地或远端。 */ stage: 2 | 3
  /** 该侧改名前的仓库相对路径。 */ from: string
  /** 该侧改名后的仓库相对路径。 */ to: string
}

/** 工作区原文中的一个冲突块。两段以标记位置命名，不推断它们与索引阶段的对应关系。 */
export interface GitConflictBlock {
  /** 工作区起始标记所在行，从 1 开始。 */ line: number
  /** 文件开头或上一个结束标记之后，到此块之前的所有普通原文。 */ before: string
  /** 上半段原文，包含原有行尾，允许为空。 */ first: string
  /** 下半段原文，包含原有行尾，允许为空。 */ second: string
  /** diff3 或 zdiff3 标记中的基底，空字符串表示空段，null 表示没有该段。 */ base: string | null
}

/** 仅供内存试选的工作区快照，不包含任何写入权限。 */
export interface GitConflictDraft {
  /** 与再次查询的详情比对，不能用仓库列表令牌替代。 */ token: string
  /** 按文件顺序排列的完整冲突块。 */ blocks: GitConflictBlock[]
  /** 最后一个结束标记之后至文件末尾的原文，保留末行换行状态。 */ tail: string
}

/** 一次只读查询返回同一仓库版本下的各阶段、工作区和改名信息。 */
export interface GitConflictDetail {
  /** 对应用户点选的未解决路径。 */ path: string
  /** Git 报告的两位未合并状态，分别表示两侧对该路径的操作。 */ code: 'UU' | 'AA' | 'DD' | 'AU' | 'UA' | 'UD' | 'DU'
  /** 按阶段编号升序排列，仅包含索引中存在的记录。 */ stages: GitConflictStage[]
  /** 当前工作区相对索引两侧的组合差异或提示。 */ working: GitDiff
  /** 仅列出能核实的改名，空数组不能排除改名。 */ renames: GitConflictRename[]
  /** 无法判断改名时的解释，可能与部分已核实的结果同时出现。 */ renameNote: string | null
  /** 仅在工作区文本可逐块试选时提供，旧版详情可省略。 */ draft?: GitConflictDraft | null
  /** 不能逐块试选时，由后端说明具体限制。 */ draftNote?: string | null
}

/** 按已保存项目标识读取本地仓库，浏览器预览沿用应用的桌面能力提示。 */
export async function loadGitRepository(projectId: string): Promise<GitRepository> {
  if (previewConflict) {
    /** 只为显式的浏览器冲突演示补上普通合并状态，不修改共享样例。 */
    const repo = (await import('./gitConflictPreview')).conflictRepository()
    return { ...repo, mergeState: { phase: 'conflicted' } }
  }
  if (previewGit) return (await import('./gitPreview')).previewRepository()
  if (!isTauri()) throw new Error('请在 Windows 桌面应用中打开项目，查看本地 Git 仓库。')
  return invoke<GitRepository>('git_repository', { projectId })
}

/** 冲突没有独立的改动层，必须携带列表版本一次读取全部预览，不另查普通文件差异。 */
export async function loadGitConflictDetail(projectId: string, path: string, expected: string): Promise<GitConflictDetail> {
  if (previewConflict) return (await import('./gitConflictPreview')).conflictDetail(path)
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中检查冲突文件。')
  if (!expected) throw new Error('缺少仓库版本，请刷新改动列表。')
  return invoke<GitConflictDetail>('git_conflict_detail', { projectId, path, expected })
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
export async function setGitStaged(projectId: string, change: GitChange, expected: string): Promise<void> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中调整暂存状态。')
  if (change.status === 'U') throw new Error('请先在外部处理该文件的冲突。')
  return invoke('git_set_staged', { projectId, change, expected })
}

/** 提交只接受用户已核对的暂存区和身份版本。返回非空说明时提交已创建但索引需恢复。 */
export async function commitGitStaged(projectId: string, expected: string, message: string, identityExpected: string): Promise<string | null> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中提交暂存内容。')
  return invoke('git_commit_staged', { projectId, expected, message, identityExpected })
}
