import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import type { AdvancePreview } from './gitAdvance'

/** 当前分支的推送快照。比较从本地记录的上游指向本地 HEAD，仅 ahead 侧属于推送范围。 */
export interface PushPreview extends AdvancePreview {
  /** 由当前分支的跟踪配置确定的远端名，与获取面板的选择无关。 */ remote: string
  /** 远端要更新的完整分支引用，允许与本地分支不同名。 */ destination: string
  /** 桌面端已脱敏的连接主机或文件仓库说明，不包含凭据或仓库地址。 */ endpoint: string
}

/** 二次确认后允许传入桌面端的值。目标和提交由原生令牌绑定，不能由前端另行指定。 */
export interface PushRequest {
  /** 用户打开推送预览时的工作树版本，确认时必须仍与工作台相同。 */ expected: string
  /** 原生预检返回的推送令牌，不得替换为只读比较版本或快进令牌。 */ token: string
  /** 每次确认单独生成的 UUID，取消请求只能命中该次任务。 */ operationId: string
}

/** 仅查询本机跟踪关系与推送配置，不传入手选的获取目标，也不连接远端。 */
export async function previewGitPush(projectId: string, expected: string): Promise<PushPreview> {
  if (previewGit) return (await import('./gitPreview')).previewPush()
  if (!isTauri()) throw new Error('请在桌面应用中预览推送。')
  return invoke('git_push_preview', { projectId, expected })
}

/** 唯一的普通推送写入口。返回空值表示已成功，非空说明表示成功后仍需核对跟踪状态。 */
export async function pushGitCurrent(projectId: string, { expected, token, operationId }: PushRequest): Promise<string | null> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中推送当前分支。')
  return invoke('git_push_current', { projectId, expected, token, operationId })
}

/** 仅申请停止指定项目的本次推送，不能据此判断远端是否已经接收提交。 */
export async function cancelGitPush(projectId: string, operationId: string): Promise<boolean> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中取消推送。')
  return invoke('git_cancel_push', { projectId, operationId })
}
