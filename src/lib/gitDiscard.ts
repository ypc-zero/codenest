import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitDiff } from './git'
import { diffRows } from './gitDiff'
import { checkedPartialRanges, type PartialRequest } from './gitPartial'

/** 核对与写入复用同一份输入。丢弃只允许工作区方向，命令不接收暂存层参数。 */
export interface DiscardRequest extends Omit<PartialRequest, 'layer'> {
  /** 丢弃时显式传 null。还原时传原备份键，同时清空文件令牌和选区。 */ restoreKey: string | null
}

/** 按项目和工作树保存的最小恢复线索，不包含正文、差异或任何确认票据。 */
export interface DiscardBackup {
  /** 工作树中的原始相对路径，原样交给后端复核。 */ path: string
  /** 后端定位备份使用的标识，不能据此跳过预览。 */ key: string
  /** 明文备份的完整路径，只供展示与核对，绝不作为写入目标提交。 */ backup: string
}

/** 实际写入完成后后端返回的三个字段，均须与本次预览一致。 */
interface DiscardReceipt extends Omit<DiscardBackup, 'path'> {
  /** true 表示已还原原件，false 表示已丢弃所选改动。 */ restore: boolean
}

/** 显示实际磁盘写入前后的差异，与精细暂存弹窗中的原始选择分开。 */
export interface DiscardReview extends DiscardReceipt {
  /** 由项目解析的工作树根目录。 */ root: string
  /** 本次操作只影响这一个工作区文件。 */ path: string
  /** 仅能配合生成该预览的原请求确认一次。 */ ticket: string
  /** 当前磁盘内容的字节数。 */ beforeSize: number
  /** 目标内容的字节数，允许清空文件。 */ afterSize: number
  /** 后端生成的完整正向补丁，界面不反转符号或拼接选中行。 */ diff: GitDiff
}

/** 严格区分两个方向，按白名单打包嵌套请求，禁止把空选区解释为整文件操作。 */
function parameters(projectId: string, { expected, path, token, ranges, restoreKey }: DiscardRequest) {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中核对工作区文件。')
  if (!projectId || !path || !expected.trim() || (restoreKey !== null && (
    !restoreKey?.trim() || token !== '' || ranges.length !== 0
  ))) throw new Error('文件版本或还原参数无效，请刷新后重试。')
  const selection = restoreKey === null ? checkedPartialRanges({ token, ranges }) : []
  return { projectId, request: { expected, path, token, ranges: selection, restoreKey } }
}

/** 只读预览。还原还需核对持久化的原备份路径，拒绝误指其他文件或同文件的另一次操作。 */
export async function reviewGitDiscard(projectId: string, request: DiscardRequest, root: string, original?: DiscardBackup) {
  const review = await invoke<DiscardReview>('git_discard_review', parameters(projectId, request))
  const restoring = request.restoreKey !== null
  if (!root || review.root !== root || review.path !== request.path || review.restore !== restoring
    || !review.ticket?.trim() || !review.key?.trim() || !review.backup?.trim()
    || (restoring && (review.key !== request.restoreKey || original?.path !== review.path
      || original.key !== review.key || original.backup !== review.backup))
    || ![review.beforeSize, review.afterSize].every(size => Number.isSafeInteger(size) && size >= 0)
    || review.diff?.kind !== 'patch' || review.diff.content.includes('\0') || /^@@@ /m.test(review.diff.content)
    || !diffRows(review.diff)?.some(row => row.patchLine !== undefined)) {
    throw new Error('无法核实工作树、备份或完整文件差异，请刷新后重新预览。')
  }
  return review
}

/** 只发送用户刚刚核对的票据。返回字段不完整或不一致时结果不明，保留原还原线索。 */
export async function applyGitDiscard(projectId: string, request: DiscardRequest, review: DiscardReview) {
  const args = parameters(projectId, request)
  if (!review.ticket?.trim() || request.path !== review.path || review.restore !== (request.restoreKey !== null)
    || (review.restore && request.restoreKey !== review.key)) throw new Error('确认已失效，请重新预览。')
  const receipt = await invoke<DiscardReceipt>('git_discard_apply', { ...args, ticket: review.ticket })
  if (receipt?.restore !== review.restore || receipt.key !== review.key || receipt.backup !== review.backup) {
    throw new Error('写入结果不明，请核对工作区文件和备份，勿直接重试。')
  }
  return receipt
}
