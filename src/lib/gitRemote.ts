import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitRepository } from './git'

/** 由本地引用和分支配置计算的上游关系。只有 tracking 能给出可靠的双向提交数。 */
export interface GitTracking {
  /** 当前工作树根目录，防止将旧响应展示给另一个项目。 */ root: string
  /** 普通分支名、初始分支名或分离状态下的短标识。 */ branch: string
  /** 查询上游时读取的实际检出状态。 */ headState: GitRepository['headState']
  /** 已有远端名称，绝不包含连接地址和凭据。 */ remotes: string[]
  /** Git 实际映射的上游名称，不根据当前分支自行拼接。 */ upstream: string | null
  /** 关联的远端，本地分支作为上游时为点号。 */ upstreamRemote: string | null
  /** 已跟踪、引用消失、未配置、无提交、分离或无法确定。 */ state: 'tracking' | 'gone' | 'none' | 'unborn' | 'detached' | 'unknown'
  /** 本地分支独有的提交数，不能比较时为 null。 */ ahead: number | null
  /** 上游缓存独有的提交数，不能比较时为 null。 */ behind: number | null
}

/** 只读预检返回的目标。连接信息在桌面端脱敏，前端不持有完整 URL。 */
export interface FetchPreview {
  /** 所选工作树的绝对路径。 */ root: string
  /** 仍在本地配置中的远端名。 */ remote: string
  /** 仅含协议及可披露的主机信息。 */ endpoint: string
  /** 即将更新的远端跟踪分支范围。 */ scope: string
  /** 绑定当前仓库、所选远端及其配置的校验值。 */ token: string
}

/** 一次点击确认对应一个操作标识，取消请求不能影响下一次尝试。 */
export interface FetchRequest {
  /** 用户确认的已配置远端名称。 */ remote: string
  /** 工作台预检时看到的仓库版本。 */ expected: string
  /** 桌面端刚生成的配置版本，不能用较新的配置悄悄替换。 */ token: string
  /** 只用于定位这一轮本机获取任务。 */ operationId: string
}

/** 打开已有仓库时从本地缓存读取跟踪状态。任何可见性变化都不能直接调用 Fetch。 */
export async function loadGitTracking(projectId: string): Promise<GitTracking> {
  if (previewGit) return (await import('./gitPreview')).previewTracking()
  if (!isTauri()) throw new Error('请在桌面应用中查看远端跟踪状态。')
  return invoke('git_tracking', { projectId })
}

/** 读取已配置远端的目标和范围。原生命令只查询本机配置，不访问远端。 */
export async function previewGitFetch(projectId: string, remote: string, expected: string): Promise<FetchPreview> {
  if (previewGit) return (await import('./gitPreview')).previewFetch(remote)
  if (!isTauri()) throw new Error('请在桌面应用中查看获取目标。')
  return invoke('git_fetch_preview', { projectId, remote, expected })
}

/** 唯一会让 Git 连接远端的入口。接口不接受地址、命令行选项或任意引用映射。 */
export async function fetchGitRemote(projectId: string, request: FetchRequest): Promise<void> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中获取远端更新。')
  const { remote, expected, token, operationId } = request
  await invoke('git_fetch_remote', { projectId, remote, expected, token, operationId })
}

/** 仅申请结束指定操作。最终结果和引用读回以原获取命令的结束为准。 */
export async function cancelGitFetch(projectId: string, operationId: string): Promise<boolean> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中取消获取。')
  return invoke('git_cancel_fetch', { projectId, operationId })
}
