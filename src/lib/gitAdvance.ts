import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitDiff } from './git'
import type { HistoryFile, HistoryPage } from './gitHistory'

/** 同一次预览的固定比较范围。分页、文件清单和补丁都使用这份原生快照。 */
export interface IncomingComparison {
  /** 比较时排除的历史。首次发布没有排除项，原生端以全零标识占位，不能显示为上游提交。 */ head: string
  /** 本次分页的唯一提交起点。查看上游独有时取上游，查看本地独有时取本地 HEAD。 */ target: string
  /** 文件比较起点。首次发布使用空树，分叉时为唯一共同祖先，不能确定则为空。 */ base: string | null
  /** 仅首次发布为 true，普通推送和快进允许省略或返回 false。 */ initial?: boolean
  /** 与项目、工作树和比较端点绑定的只读版本。 */ version: string
  /** 上游分叉预览主方向附带的跟踪映射版本，原样传回预检与合并命令。 */ mergeVersion?: string
}

/** 只根据本机引用计算的分支比较。两个方向都按本地分支的视角统计领先与落后。 */
export interface AdvancePreview {
  /** 本次操作覆盖的完整工作树。 */ root: string
  /** 当前检出的本地分支。 */ branch: string
  /** 当前上游的显示名称，首次发布时为成功后拟设置的上游。 */ upstream: string
  /** 本地独有提交数量。首次发布为本地分支全部可达提交数，不能据此推断传输量。 */ ahead: number
  /** 上游独有提交数量。 */ behind: number
  /** 固定的比较端点和只读版本。 */ comparison: IncomingComparison
  /** 仅分叉时提供另一侧。由原生端交换同一对端点并单独签发只读版本，不能作为写入令牌。 */ reverse?: IncomingComparison | null
  /** 当前操作受阻的原因，仍可使用只读比较版本查看变化。 */ blockedReason: string | null
  /** 仅当前方向可写时由原生端提供，不能跨方向使用。 */ token: string | null
}

/** 用户二次确认的上下文。工作台显示目标摘要，原生端独立验证快照并决定精确目标。 */
export interface AdvanceRequest {
  /** 预览时的 HEAD 和索引版本。 */ expected: string
  /** 与当前分支、跟踪配置和目标提交绑定的原生版本。 */ token: string
  /** 仅用于工作台确认反馈，不作为 Git 命令行参数传递。 */ target: string
}

/** 浏览器开发预览以外的环境必须由桌面容器提供 Git 命令。 */
function requireDesktop() {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中比较分支或快进上游。')
}

/** 打开弹窗时才检查本地工作树和可快进条件，不执行获取。 */
export async function previewGitAdvance(projectId: string, expected: string): Promise<AdvancePreview> {
  if (previewGit) return (await import('./gitPreview')).previewAdvance()
  requireDesktop()
  return invoke('git_advance_preview', { projectId, expected })
}

/** 从固定的 target 继续分页，首次发布沿用 initial 标志以保留全部可达历史。 */
export async function loadIncomingPage(projectId: string, comparison: IncomingComparison, offset: number, limit: number): Promise<HistoryPage> {
  if (previewGit) {
    /** 演示也从固定的比较方向取分页，避免推送预览混入上游独有历史。 */
    const { commits } = (await import('./gitPreview')).previewChanges(comparison)
    return { commits: commits.slice(offset, offset + limit), hasMore: commits.length > offset + limit }
  }
  requireDesktop()
  return invoke('git_incoming_page', { projectId, comparison, offset, limit })
}

/** 读取两个提交之间的最终文件变化，不累加中途撤销的修改。 */
export async function loadIncomingFiles(projectId: string, comparison: IncomingComparison): Promise<HistoryFile[]> {
  if (previewGit) return (await import('./gitPreview')).previewChanges(comparison).files
  requireDesktop()
  return invoke('git_incoming_files', { projectId, comparison })
}

/** 仅请求用户选择的文件，包括重命名前的原路径。 */
export async function loadIncomingDiff(projectId: string, comparison: IncomingComparison, file: HistoryFile): Promise<GitDiff> {
  if (previewGit) return (await import('./gitPreview')).previewChanges(comparison).diff(file)
  requireDesktop()
  return invoke('git_incoming_diff', { projectId, comparison, path: file.path, originalPath: file.originalPath })
}

/** 唯一的快进写入口。拒绝浏览器演示，且不接收远端地址、命令选项或任意目标引用。 */
export async function fastForwardGit(projectId: string, { expected, token }: AdvanceRequest): Promise<string | null> {
  requireDesktop()
  return invoke('git_fast_forward', { projectId, expected, token })
}
