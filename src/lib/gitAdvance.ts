import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitDiff } from './git'
import type { HistoryFile, HistoryPage } from './gitHistory'

/** 同一次预览的固定比较范围。分页、文件清单和补丁都使用这份原生快照。 */
export interface IncomingComparison {
  /** 打开预览时实际检出的提交。 */ head: string
  /** 已获取的上游提交，不会解析为较新的分支位置。 */ target: string
  /** 文件比较起点，已分叉时为唯一共同祖先，不能确定则为空。 */ base: string | null
  /** 与项目、工作树和比较端点绑定的只读版本。 */ version: string
}

/** 只根据本机引用计算的上游预览，受阻时仍可查询快照。 */
export interface AdvancePreview {
  /** 本次操作覆盖的完整工作树。 */ root: string
  /** 当前检出的本地分支。 */ branch: string
  /** 根据分支跟踪配置得到的上游显示名称。 */ upstream: string
  /** 本地独有提交数量。 */ ahead: number
  /** 上游独有提交数量。 */ behind: number
  /** 固定的比较端点和只读版本。 */ comparison: IncomingComparison
  /** 索引、工作树或历史条件不允许快进时的具体原因。 */ blockedReason: string | null
  /** 只有可以直接快进时才由原生端提供的写入版本。 */ token: string | null
}

/** 用户二次确认的上下文。工作台显示目标摘要，原生端独立验证快照并决定精确目标。 */
export interface AdvanceRequest {
  /** 预览时的 HEAD 和索引版本。 */ expected: string
  /** 与当前分支、跟踪配置和目标提交绑定的原生版本。 */ token: string
  /** 仅用于工作台确认反馈，不作为 Git 命令行参数传递。 */ target: string
}

/** 浏览器开发预览以外的环境必须由桌面容器提供 Git 命令。 */
function requireDesktop() {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中查看或快进上游。')
}

/** 打开弹窗时才检查本地工作树和可快进条件，不执行获取。 */
export async function previewGitAdvance(projectId: string, expected: string): Promise<AdvancePreview> {
  if (previewGit) return (await import('./gitPreview')).previewAdvance()
  requireDesktop()
  return invoke('git_advance_preview', { projectId, expected })
}

/** 从同一版本继续读取上游独有提交，排除本地已有历史。 */
export async function loadIncomingPage(projectId: string, comparison: IncomingComparison, offset: number, limit: number): Promise<HistoryPage> {
  if (previewGit) {
    const { incomingCommits } = await import('./gitPreview')
    return { commits: incomingCommits.slice(offset, offset + limit), hasMore: incomingCommits.length > offset + limit }
  }
  requireDesktop()
  return invoke('git_incoming_page', { projectId, comparison, offset, limit })
}

/** 读取两个提交之间的最终文件变化，不累加中途撤销的修改。 */
export async function loadIncomingFiles(projectId: string, comparison: IncomingComparison): Promise<HistoryFile[]> {
  if (previewGit) return (await import('./gitPreview')).incomingFiles
  requireDesktop()
  return invoke('git_incoming_files', { projectId, comparison })
}

/** 仅请求用户选择的文件，包括重命名前的原路径。 */
export async function loadIncomingDiff(projectId: string, comparison: IncomingComparison, file: HistoryFile): Promise<GitDiff> {
  if (previewGit) return (await import('./gitPreview')).incomingDiff(file)
  requireDesktop()
  return invoke('git_incoming_diff', { projectId, comparison, path: file.path, originalPath: file.originalPath })
}

/** 唯一的快进写入口。拒绝浏览器演示，且不接收远端地址、命令选项或任意目标引用。 */
export async function fastForwardGit(projectId: string, { expected, token }: AdvanceRequest): Promise<string | null> {
  requireDesktop()
  return invoke('git_fast_forward', { projectId, expected, token })
}
