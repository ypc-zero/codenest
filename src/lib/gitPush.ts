import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import type { AdvancePreview } from './gitAdvance'

/** 当前分支的推送快照。比较从本地记录的上游指向本地 HEAD，仅 ahead 侧属于推送范围。 */
export interface PushPreview extends AdvancePreview {
  /** 由当前分支的跟踪配置确定的远端名，与获取面板的选择无关。 */ remote: string
  /** 远端要更新的完整分支引用，允许与本地分支不同名。 */ destination: string
  /** 桌面端已脱敏的连接主机或文件仓库说明，不包含凭据或仓库地址。 */ endpoint: string
}

/** 仅查询本机跟踪关系与推送配置，不传入手选的获取目标，也不连接远端。 */
export async function previewGitPush(projectId: string, expected: string): Promise<PushPreview> {
  if (previewGit) return (await import('./gitPreview')).previewPush()
  if (!isTauri()) throw new Error('请在桌面应用中预览推送。')
  return invoke('git_push_preview', { projectId, expected })
}
