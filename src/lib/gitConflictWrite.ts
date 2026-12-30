import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitConflictDetail, type GitDiff } from './git'

/** 依次表示上半、下半、先上后下、先下后上及基底。未选状态不得通过 IPC。 */
export type GitConflictChoice = 'first' | 'second' | 'both' | 'reverse' | 'base'

/** 两次命令共用的单文件请求。正文由桌面端重新生成，备份位置也由桌面端决定。 */
export interface ConflictRequest {
  /** 当前未合并文件的仓库相对路径。 */ path: string
  /** 读取详情所用的仓库列表版本。 */ expected: string
  /** 逐块试选使用原文快照令牌，检查还原时明确传 null。 */ draftToken: string | null
  /** 按原文顺序每块一个选择，还原时为空数组。 */ choices: GitConflictChoice[]
}

/** 桌面端确认完成的操作与原件位置，仅供显示。 */
export interface ConflictReceipt {
  /** Git 管理目录中的明文原件位置。 */ backup: string
  /** true 表示还原原件，false 表示写入试选结果。 */ restore: boolean
}

/** 后端对本次请求生成的待确认差异，不跨文件、刷新或弹窗复用。 */
export interface ConflictReview extends ConflictReceipt {
  /** 只与生成此差异的原请求一起提交。 */ ticket: string
  /** 已核验的工作树根目录。 */ root: string
  /** 待改写的单个文件路径。 */ path: string
  /** 当前工作区原文的字节数。 */ beforeSize: number
  /** 确认操作后文件的字节数，允许为零。 */ afterSize: number
  /** 从工作区当前内容到目标内容的差异。 */ diff: GitDiff
}

/** 仅普通合并中的文本冲突可进入检查。选中一整侧后工作区可能仅返回无组合差异的提示。 */
export function supportsConflictWrite(detail: GitConflictDetail) {
  return (detail.code === 'UU' || detail.code === 'AA')
    && detail.working.kind !== 'binary' && !detail.working.content.includes('\0')
    && [2, 3].every(side => detail.stages.some(item => item.stage === side))
    && detail.stages.every(item => item.preview.kind === 'text' && !item.preview.content.includes('\0')
      && (item.mode === '100644' || item.mode === '100755'))
}

/** 在 IPC 边界重新提取允许的字段，避免透传响应中的正文、备份路径或其它额外属性。 */
function parameters(projectId: string, { path, expected, draftToken, choices }: ConflictRequest) {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中核对冲突文件。')
  if (!projectId || !path || !expected.trim() || (draftToken === null
    ? choices.length !== 0
    : !draftToken.trim() || !choices.length || choices.some(value => !['first', 'second', 'both', 'reverse', 'base'].includes(value)))) {
    throw new Error('冲突选择无效，请刷新后重读文件。')
  }
  return { projectId, request: { path, expected, draftToken, choices: [...choices] } }
}

/** 只读核对，禁止把其他路径、反方向操作或不可展示的差异带入确认。 */
export async function reviewGitConflict(projectId: string, request: ConflictRequest, root: string) {
  /** 工作树根目录与回执比对，不作为请求参数下发。 */
  const review = await invoke<ConflictReview>('git_conflict_review', parameters(projectId, request))
  if (!root || review.root !== root || review.path !== request.path || review.restore !== (request.draftToken === null)
    || !review.ticket.trim() || !review.backup.trim() || review.diff.kind !== 'patch'
    || !review.diff.content.trim() || review.diff.content.includes('\0')
    || ![review.beforeSize, review.afterSize].every(size => Number.isSafeInteger(size) && size >= 0)) {
    throw new Error('无法核实本次文件差异，请刷新后重新检查。')
  }
  return review
}

/** 仅接受本次核对产生的票据，写入失败不自动重试。 */
export async function applyGitConflict(projectId: string, request: ConflictRequest, ticket: string) {
  /** 每次都检查桌面环境，不能依赖按钮是否可见。 */
  const args = parameters(projectId, request)
  if (!ticket.trim()) throw new Error('缺少确认票据，请重新核对差异。')
  return invoke<ConflictReceipt>('git_conflict_apply', { ...args, ticket })
}
