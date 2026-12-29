import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import type { AdvancePreview } from './gitAdvance'

/** 当前分支向远端写入前的只读快照。普通推送从上游比较，首次发布从空树比较。 */
export interface PushPreview extends AdvancePreview {
  /** 普通推送由上游确定，首次发布由用户单独选择，与获取面板的选择无关。 */ remote: string
  /** 远端完整分支引用。首次发布仅接受与本地同名的分支。 */ destination: string
  /** 桌面端已脱敏的连接主机或文件仓库说明，不包含凭据或仓库地址。 */ endpoint: string
}

/** 二次确认后允许传入桌面端的值。目标和提交由原生令牌绑定，不能由前端另行指定。 */
export interface PushRequest {
  /** 用户打开推送预览时的工作树版本，确认时必须仍与工作台相同。 */ expected: string
  /** 原生预检返回的推送令牌，不得替换为只读比较版本或快进令牌。 */ token: string
  /** 每次确认单独生成的 UUID，取消请求只能命中该次任务。 */ operationId: string
}

/** 首次发布额外绑定用户在预览前选定的远端，分支和连接信息仍由桌面端核对。 */
export interface PublishRequest extends PushRequest {
  /** 来自当前工作树配置的远端名，只允许沿用已预览的选项。 */ remote: string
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

/** 仅从本机读取所选远端配置、当前分支历史及最终文件范围，不探测远端分支是否存在。 */
export async function previewGitPublish(projectId: string, expected: string, remote: string): Promise<PushPreview> {
  if (previewGit) return (await import('./gitPreview')).previewPublish(remote)
  if (!isTauri()) throw new Error('请在桌面应用中预览发布。')
  return invoke('git_publish_preview', { projectId, expected, remote })
}

/** 仅在二次确认后新建远端同名分支。非空返回值已包含成功及上游未设置完成的说明。 */
export async function publishGitBranch(projectId: string, { expected, remote, token, operationId }: PublishRequest): Promise<string | null> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中发布当前分支。')
  return invoke('git_publish_branch', { projectId, expected, remote, token, operationId })
}

/** 仅申请停止指定项目的本次推送，不能据此判断远端是否已经接收提交。 */
export async function cancelGitPush(projectId: string, operationId: string): Promise<boolean> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中取消推送。')
  return invoke('git_cancel_push', { projectId, operationId })
}
