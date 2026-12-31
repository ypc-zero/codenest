import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import { validObjectId } from './gitTags'

/** 每个操作绑定列表选择，不允许仅靠某个分支短名或用户输入的路径打开或删除目录。 */
export interface Selection {
  /** Git 返回的完整路径，保留原始拼写。 */ path: string
  /** 所选工作树的版本。 */ token: string
}

/** 列表只展示元数据，单击后才单独加载该目录的改动摘要。 */
export interface WorktreeEntry extends Selection {
  /** 本地短名，分离 HEAD 或裸库为空。 */ branch: string | null
  /** 当前完整提交号，无提交时为空。 */ oid: string | null
  /** 主工作树或裸仓库。 */ main: boolean
  /** 当前标签所在工作树。 */ current: boolean
  /** 裸仓库没有可打开的工作区。 */ bare: boolean
  /** 受 Git 工作树锁保护。 */ locked: boolean
  /** 锁定或登记失效的原因。 */ reason: string | null
  /** Git 标记为可清理，仅提示。 */ prunable: boolean
  /** 列表阶段确认目录可访问。 */ available: boolean
}

/** 弹窗入口。创建不携带既有行，避免空路径被解读为移除目标。 */
export type WorktreeTarget = { kind: 'add' } | { kind: 'view'; entry: WorktreeEntry }

/** 目标项目在数据库中的规范路径和只读摘要，改动按层计数。 */
export interface WorktreeDetail {
  /** 规范目录。 */ path: string
  /** 暂存项数。 */ staged: number
  /** 未暂存项数。 */ unstaged: number
  /** 未跟踪项数。 */ untracked: number
  /** 存在未完成或无法确认的操作。 */ busy: boolean
}

/** 明确选择新分支或已有分支，目录名不影响选择。 */
export interface WorktreeInput {
  /** 新目录绝对路径。 */ path: string
  /** 本地短名。 */ branch: string
  /** 仅新分支从当前 HEAD 起步。 */ newBranch: boolean
}

/** 移除前独立核对的目录、分支和提交。 */
export interface Removal extends Selection {
  /** 目录实际检出的本地分支。 */ branch: string | null
  /** 固定的提交对象。 */ oid: string
}

/** 四种确认共用原仓库版本，创建和移除额外要求独立预检令牌。 */
export type WorktreeRequest = { expected: string } & (
  | { action: 'add'; input: WorktreeInput; token: string }
  | { action: 'lock' | 'unlock'; selection: Selection; reason: string }
  | { action: 'remove'; selection: Selection; token: string }
)

/** 只用于 Windows 项目定位、标签保护和刷新通知。写入仍须原生端核对。 */
export function directoryPrefix(path: string) {
  return path.replaceAll('\\', '/').replace(/\/+$/, '').toLowerCase() + '/'
}

/** 同一工作树里的子项目也可能持有草稿，目录前缀比较必须包含分隔符。 */
export function hasOpenWorktree(path: string, tabs: readonly string[]) {
  const root = directoryPrefix(path)
  return tabs.some(tab => directoryPrefix(tab).startsWith(root))
}

/** 只将选择所需的原始字段发送给桌面端。 */
export function selectedTree({ path, token }: Selection): Selection {
  if (!path || !token) throw new Error('工作树选择已过期，请重新选择。')
  return { path, token }
}

/** 统一展示没有检出分支的状态，不把尚无提交的工作树标成分离 HEAD。 */
export function treeLabel(entry: WorktreeEntry) {
  return entry.bare ? '裸仓库' : entry.branch ?? (entry.oid ? '分离 · ' + entry.oid.slice(0, 10) : '无提交')
}

/** 主工作树、当前树、失效项和锁定项不进入移除确认。 */
export function removalBlock(entry: WorktreeEntry, tabs: readonly string[], path = entry.path) {
  if (entry.bare || entry.main || entry.current) return '主工作树和当前工作树不能移除。'
  if (!entry.available || entry.prunable) return '目录不可用，请先在磁盘上核对登记。'
  if (entry.locked) return '请先解锁这棵工作树。'
  if (hasOpenWorktree(path, tabs)) return '请先关闭该目录及子项目的工作台标签。'
  return ''
}

/** 按需读取清单；错误版本不能显示为没有工作树。 */
export async function loadWorktrees(projectId: string, expected: string) {
  if (previewGit || !isTauri()) return []
  const rows = await invoke<WorktreeEntry[]>('git_worktrees', { projectId, expected })
  if (!Array.isArray(rows) || rows.some(row => !row.path || !row.token || (row.oid !== null && !validObjectId(row.oid))
    || [row.main, row.current, row.locked, row.bare, row.available, row.prunable].some(flag => typeof flag !== 'boolean'))) {
    throw new Error('工作树清单不完整，请刷新。')
  }
  return rows
}

/** 当前目录摘要无须全量读取所有工作树。 */
export function worktreeDetail(projectId: string, expected: string, entry: WorktreeEntry) {
  return invoke<WorktreeDetail>('git_worktree_detail', { projectId, expected, selection: selectedTree(entry) })
}

/** 工具只能引用已保存标识。空值明确表示系统文件管理器。 */
export function launchWorktree(projectId: string, expected: string, entry: WorktreeEntry, toolId: string | null) {
  return invoke<void>('git_worktree_launch', { projectId, expected, selection: selectedTree(entry), toolId })
}

/** 预览展示原生端解析的最终绝对路径和完整起点，确认时仍发送原始输入。 */
export async function previewWorktree(projectId: string, expected: string, input: WorktreeInput) {
  const preview = await invoke<WorktreeInput & { oid: string; token: string }>('git_worktree_add_preview', { projectId, expected, ...input })
  if (!preview.token || !preview.path || !validObjectId(preview.oid) || preview.branch !== input.branch || preview.newBranch !== input.newBranch)
    throw new Error('无法确认创建目标，请重新预览。')
  return preview
}

/** 同步比对选中行和预检的提交与分支，路径别名由 Rust 按真实身份核实。 */
export async function previewRemoval(projectId: string, expected: string, entry: WorktreeEntry) {
  const preview = await invoke<Removal>('git_worktree_remove_preview', { projectId, expected, selection: selectedTree(entry) })
  if (!preview.token || !preview.path || !validObjectId(preview.oid) || preview.oid !== entry.oid || preview.branch !== entry.branch)
    throw new Error('工作树检出状态已变化，请重新选择。')
  return preview
}

/** 只有显式操作能调用各自的桌面写入命令。未知请求不得默认为移除。 */
export async function writeWorktree(projectId: string, request: WorktreeRequest) {
  const base = { projectId, expected: request.expected }
  if (!isTauri() || previewGit || !request.expected) throw new Error('请在桌面工作台重新核对工作树。')
  if (request.action === 'add' && request.token)
    return invoke<string | null>('git_worktree_add', { ...base, ...request.input, token: request.token })
  if (request.action === 'lock' || request.action === 'unlock')
    return invoke<string | null>('git_worktree_lock', { ...base, selection: selectedTree(request.selection),
      locked: request.action === 'lock', reason: request.action === 'lock' ? request.reason : '' })
  if (request.action === 'remove' && request.token)
    return invoke<string | null>('git_worktree_remove', { ...base, selection: selectedTree(request.selection), token: request.token })
  throw new Error('工作树操作缺少有效预检，请重新核对。')
}
