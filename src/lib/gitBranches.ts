import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'

/** 本地分支列表的一行。分支名与提交标识一起绑定用户看到的目标。 */
export interface LocalBranch {
  /** 不带 refs/heads/ 前缀的本地分支名。 */ name: string
  /** 分支指向的完整提交标识，只有展示时允许缩短。 */ oid: string
  /** 检出此分支的工作树路径，未被检出时为空。 */ worktreePath: string | null
}

/** 桌面端按工作台快照核对后返回的本地分支与仓库级限制。 */
export interface LocalBranches {
  /** 仅含本地分支，不混入历史页的标签或远端跟踪引用。 */ branches: LocalBranch[]
  /** 禁止新建及切换的具体原因，允许操作时为空。 */ blockedReason: string | null
}

/** 经用户确认后交给工作台统一执行的本地分支写入请求。 */
export interface BranchRequest {
  /** 要切换到的本地分支短名，保留用户输入的原文。 */ name: string
  /** 为真时从当前 HEAD 新建并切换，否则只切换已有分支。 */ create: boolean
  /** 已有分支在列表中的完整提交标识，从当前 HEAD 新建时必须为空。 */ targetOid: string | null
  /** 读取分支列表时工作台持有的 writeToken，写入前再由桌面端核验。 */ expected: string
}

/** 打开菜单时才读取分支。开发预览沿用样例仓库和提交前缀，不访问磁盘。 */
export async function loadGitLocalBranches(projectId: string, expected: string): Promise<LocalBranches> {
  if (previewGit) {
    const { repository, commits } = await import('./gitPreview')
    return {
      branches: [
        { name: repository.branch, oid: commits[0].oid.padEnd(40, '0'), worktreePath: repository.root },
        { name: 'feature/compact-list', oid: commits[1].oid.padEnd(40, '0'), worktreePath: null },
        { name: 'fix/toolbar', oid: commits[2].oid.padEnd(40, '0'), worktreePath: '演示工作树/工具栏修复' },
      ],
      blockedReason: null,
    }
  }
  if (!isTauri()) throw new Error('请在 Windows 桌面应用中查看本地分支。')
  return invoke('git_local_branches', { projectId, expected })
}

/** 仅由工作台的写入流程调用。原样传递切换成功后的警告或桌面端拒绝原因。 */
export async function switchGitBranch(projectId: string, request: BranchRequest): Promise<string | null> {
  if (previewGit || !isTauri()) throw new Error('浏览器只支持预览，请在桌面应用中新建或切换分支。')
  const { name, create, targetOid, expected } = request
  if (create ? targetOid !== null : !targetOid) throw new Error('分支目标与操作不符，请重新选择分支。')
  return invoke('git_switch_branch', { projectId, expected, name, create, targetOid })
}
