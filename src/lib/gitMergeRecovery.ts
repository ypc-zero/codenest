import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitDiff } from './git'

/** 按清单路径从备份比较到当前工作树。大小为 0 表示空文件，只有 null 表示缺失。 */
export interface RecoveryFile {
  /** 清单中的工作树相对路径，原样交回桌面端。 */ path: string
  /** 合并前保全的字节数。 */ before: number | null
  /** 核对时工作树文件的字节数。 */ current: number | null
  /** 同字节、内容改变、仅当前存在、仅备份存在或双方缺失。 */ status: 'same' | 'changed' | 'added' | 'removed' | 'absent'
}

/** 只读核对结果。清单中的提交不代表实际引用已更新，也不能证明备份来源。 */
export interface MergeRecovery {
  /** 此次核对专用的不透明令牌，与工作台的普通写入令牌无关。 */ token: string
  /** 桌面端实际解析的工作树根目录。 */ root: string
  /** 清单记录的原本地提交。 */ head: string
  /** 清单记录的合入端提交。 */ target: string
  /** 拟写入本地分支的双亲提交。 */ commit: string
  /** 现场实际 HEAD，无法确定时为 null。 */ currentHead: string | null
  /** 原索引与实际索引的字节比较，missing 指实际索引缺失。 */ indexStatus: 'same' | 'changed' | 'missing'
  /** 只列备份清单中的路径，不代表工作树的全部编辑。 */ files: RecoveryFile[]
}

/** 拒绝缺字段和矛盾的缺失标记。等长文件仍可能不同，内容判断始终以桌面端为准。 */
function validFile(file: RecoveryFile) {
  if (!file || typeof file.path !== 'string' || !file.path || file.path.includes('\0')) return false
  /** 两端字节数只能是非负整数或明确的缺失标记。 */
  const { before, current, status } = file
  if (![before, current].every(size => size === null || (Number.isSafeInteger(size) && size >= 0))) return false
  if (before === null) return status === (current === null ? 'absent' : 'added')
  if (current === null) return status === 'removed'
  return status === 'changed' || (status === 'same' && before === current)
}

/** 仅在用户主动打开或重新核对时读取。目录不符、清单不完整时不交付令牌。 */
export async function readRecovery(projectId: string, root: string): Promise<MergeRecovery> {
  if (!previewGit && !isTauri()) throw new Error('请在桌面应用中核对合并备份。')
  /** 演示沿用工作台的虚构仓库，不调用任何原生命令。 */
  const result = previewGit ? (await import('./gitPreview')).previewRecovery()
    : await invoke<MergeRecovery>('git_merge_recovery', { projectId })
  if (!result || result.root !== root || typeof result.token !== 'string' || !result.token.trim()
    || ![result.head, result.target, result.commit, ...(result.currentHead === null ? [] : [result.currentHead])]
      .every(id => typeof id === 'string' && !!id.trim())
    || !['same', 'changed', 'missing'].includes(result.indexStatus)
    || !Array.isArray(result.files) || !result.files.every(validFile)
    || new Set(result.files.map(file => file.path)).size !== result.files.length) {
    throw new Error('备份核对结果不完整或工作树已变化，请刷新仓库后重新核对。')
  }
  return result
}

/** 只传所选清单路径和本次令牌，不能用普通工作区差异替代备份差异。 */
export async function readRecoveryDiff(projectId: string, token: string, path: string): Promise<GitDiff> {
  if (!previewGit && !isTauri()) throw new Error('请在桌面应用中查看备份差异。')
  /** 非文本结果仍交给通用差异组件显示原生端说明。 */
  const result = previewGit ? (await import('./gitPreview')).previewRecoveryDiff(path)
    : await invoke<GitDiff>('git_merge_recovery_diff', { projectId, token, path })
  if (!result || typeof result.content !== 'string' || !['patch', 'text', 'binary', 'large', 'notice'].includes(result.kind)) {
    throw new Error('无法读取完整的备份差异，请重新核对。')
  }
  return result
}

/** 在选择目录和最终调用前分别检查，演示模式永不获得真实写入入口。 */
export function recoveryExportAvailable() {
  return !previewGit && isTauri()
}

/** 只传原生选择的父目录。子目录由桌面端新建，回执不明时不能猜路径或补发。 */
export async function exportRecovery(projectId: string, token: string, parent: string) {
  if (!recoveryExportAvailable()) throw new Error('请在桌面应用中导出备份。')
  const path = await invoke<string>('git_merge_recovery_export', { projectId, token, parent })
  if (typeof path !== 'string' || !path.trim() || path === parent) {
    throw new Error('未收到新目录路径，请先检查所选父目录，不要直接重试。')
  }
  return path
}
