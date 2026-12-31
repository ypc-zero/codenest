import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitDiff } from './git'
import type { HistoryFile, HistoryPage } from './gitHistory'

/** 同一次预览的固定比较范围。分页、文件清单和补丁都使用这份原生快照。 */
export interface IncomingComparison {
  /** 指定分支的完整引用，随主比较原样交给合并预检与执行。 */ reference?: string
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
  /** 指定分支时为完整引用，否则为当前或拟设置的上游名称。 */ upstream: string
  /** 本地独有提交数量。首次发布为本地分支全部可达提交数，不能据此推断传输量。 */ ahead: number
  /** 合入来源独有的提交数量。 */ behind: number
  /** 固定的比较端点和只读版本。 */ comparison: IncomingComparison
  /** 分叉或指定分支比较中当前分支领先时提供的反向只读范围。 */ reverse?: IncomingComparison | null
  /** 当前操作受阻的原因，仍可使用只读比较版本查看变化。 */ blockedReason: string | null
  /** 仅当前方向可写时由原生端提供，不能跨方向使用。 */ token: string | null
}

/** 用户二次确认的上下文。工作台显示目标摘要，原生端独立验证快照并决定精确目标。 */
export interface AdvanceRequest {
  /** 预览时的 HEAD 和索引版本。 */ expected: string
  /** 与当前分支、跟踪配置和目标提交绑定的原生版本。 */ token: string
  /** 确认时展示的完整提交，指定分支快进时用于复核引用。 */ target: string
  /** 仅指定分支快进时携带，省略时沿用上游快进。 */ reference?: string
}

/** 浏览器开发预览以外的环境必须由桌面容器提供 Git 命令。 */
function requireDesktop() {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中比较分支或快进当前分支。')
}

/** 只读取用户选中的本机引用和完整提交，不解析默认上游或访问远端。 */
export async function previewGitBranch(projectId: string, expected: string, reference: string, oid: string): Promise<AdvancePreview> {
  requireDesktop()
  return invoke('git_branch_compare', { projectId, expected, reference, oid })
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

/** 按预览来源分派，指定引用失效时禁止退回默认上游。 */
export async function fastForwardGit(projectId: string, { expected, token, reference, target }: AdvanceRequest): Promise<string | null> {
  requireDesktop()
  if (reference !== undefined) return invoke('git_branch_forward', { projectId, expected, token, reference, oid: target })
  return invoke('git_fast_forward', { projectId, expected, token })
}
