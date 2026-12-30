import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import { validManifest, type RecoveryManifest } from './gitMergeRecovery'

/** 已导出的副本自带完整清单，不绑定当前工作台的项目、工作树或索引。 */
export interface RecoveryPreview extends RecoveryManifest {
  /** 原生端实际核对的导出目录，重建时与令牌成对回传。 */ source: string
  /** 只展示原索引大小，不计入原文件合计。 */ indexSize: number
  /** 清单顺序与原始路径保持不变。只有 null 表示合并前没有原件。 */
  files: Array<{ path: string; size: number | null }>
}

/** 桌面应用与只读演示共享弹窗，目录选择与实际读写只允许在原生环境进行。 */
export function recoveryDesktop() {
  return !previewGit && isTauri()
}

/** 仅接受可精确显示的字节数，零字节文件也必须重建。 */
function validSize(size: number) {
  return Number.isSafeInteger(size) && size >= 0
}

/** 核对原生响应的结构，路径安全与内容摘要均由桌面端核验。 */
export async function readRecoveryPreview(source: string): Promise<RecoveryPreview> {
  if (previewGit) return (await import('./gitPreview')).previewExportedRecovery()
  if (!recoveryDesktop()) throw new Error('请在桌面应用中选择导出目录。')
  if (!source.trim()) throw new Error('请选择已有的导出目录。')
  const result = await invoke<RecoveryPreview>('git_recovery_preview', { source })
  if (!result || !validManifest(result) || typeof result.source !== 'string' || !result.source.trim()
    || !validSize(result.indexSize) || !Array.isArray(result.files)
    || !result.files.every(file => file && typeof file.path === 'string' && !!file.path && !file.path.includes('\0')
      && (file.size === null || validSize(file.size)))
    || new Set(result.files.map(file => file.path)).size !== result.files.length) {
    throw new Error('导出副本的预览信息不完整，请重新选择可信副本。')
  }
  return result
}

/** 清单中的缺失项仅用于说明，不能生成空占位文件。 */
export function recoveryTotals(files: RecoveryPreview['files']) {
  let count = 0
  let bytes = 0
  for (const { size } of files) {
    if (size === null) continue
    count++
    bytes += size
  }
  return { count, bytes, skipped: files.length - count }
}

/** 只交付已预览的原生路径和令牌，原件列表与输出目录名不由前端指定。 */
export async function rebuildRecovery(report: RecoveryPreview, parent: string) {
  if (!recoveryDesktop()) throw new Error('请在桌面应用中重建文件。')
  if (report.version !== 2 || !report.files.some(file => file.size !== null) || !parent.trim()) {
    throw new Error('请重新预览含有原件的 v2 副本并选择父目录。')
  }
  const { source, token } = report
  const path = await invoke<string>('git_recovery_rebuild', { source, token, parent })
  // 只接受桌面端给出的绝对路径。回执不明时不自行拼接路径，也不自动重试。
  if (typeof path !== 'string' || !/^(?:[a-z]:[\\/]|\/|\\\\)/i.test(path) || path === parent || path === source) {
    throw new Error('未收到新目录的绝对路径，请先检查所选父目录，不要直接重试。')
  }
  return path
}
