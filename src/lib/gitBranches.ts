import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'

/** 本地整理只接受资源树中核对过的分支，操作类型独立于名称字段。 */
export type ManageBranchRequest = {
  /** 用户看到的本地分支短名。 */ name: string
  /** 该分支当时指向的完整提交。 */ oid: string
  /** 当前工作树的写入版本。 */ expected: string
} & ({ action: 'rename'; newName: string } | { action: 'delete'; newName: null })

/** 经确认后才发起写入。成功后更新收藏，失败或结果不明时保留原偏好。 */
export async function manageGitBranch(projectId: string, root: string, request: ManageBranchRequest) {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中整理本地分支。')
  const warning = await invoke<string | null>('git_manage_branch', { projectId, ...request })
  if (!warning) {
    const prefs = resourcePreferences(root)
    if (prefs.stars.delete('refs/heads/' + request.name)) {
      if (request.newName) prefs.stars.add('refs/heads/' + request.newName)
      saveResourcePreferences(prefs)
    }
  }
  return warning
}

/** 按工作树隔离偏好。存储损坏或不可用时仍能浏览分支。 */
export function resourcePreferences(root: string) {
  const key = 'codenest.git.resources.v1:' + root
  const stars = new Set<string>()
  const groups = new Map<string, boolean>()
  try {
    const data = JSON.parse(localStorage.getItem(key) ?? '{}')
    if (Array.isArray(data.stars)) for (const name of data.stars) {
      if (typeof name === 'string') stars.add(name)
    }
    for (const [name, open] of Object.entries(data.groups ?? {})) {
      if (typeof open === 'boolean') groups.set(name, open)
    }
  } catch { /* 禁用存储时仍可使用会话内偏好。 */ }
  return { key, stars, groups }
}

/** 收藏或名称变化后保存同一份完整引用清单，不触碰另一工作树。 */
export function saveResourcePreferences({ key, stars, groups }: ReturnType<typeof resourcePreferences>) {
  try {
    localStorage.setItem(key, JSON.stringify({ stars: [...stars], groups: Object.fromEntries(groups) }))
  } catch { /* 偏好存储失败不能把已完成的 Git 写入误报为失败。 */ }
}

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

/** 本地记录的远端引用，跟踪关系由桌面端从配置解析。 */
export interface RemoteBranch {
  /** 包含远端名称的短引用，如 origin/feature/x。 */ name: string
  /** 读取时远端跟踪引用的完整提交号。 */ oid: string
  /** 配置中的远端名，可能包含斜杠。 */ remote: string
  /** 去掉远端名后的分支路径。 */ branch: string
  /** 明确跟踪该引用的所有本地分支。 */ tracking: LocalBranch[]
}

/** 经用户确认后交给工作台统一执行的本地分支写入请求。 */
export interface BranchRequest {
  /** 要切换到的本地分支短名，保留用户输入的原文。 */ name: string
  /** 为真时从指定远端或当前 HEAD 新建并切换。 */ create: boolean
  /** 已有本地分支的完整提交标识，新建时必须为空。 */ targetOid: string | null
  /** 跟踪操作绑定的完整 refs/remotes/ 引用。 */ remoteRef?: string
  /** 配合 remoteRef 复核远端目标，不能替代本地 targetOid。 */ remoteOid?: string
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

/** 仅查询本地跟踪引用，不触发 fetch。演示模式沿用本地样例。 */
export async function loadGitRemoteBranches(projectId: string, expected: string): Promise<RemoteBranch[]> {
  if (previewGit) {
    const { branches } = await loadGitLocalBranches(projectId, expected)
    return branches.map((item, index) => ({
      remote: 'origin', branch: item.name, name: 'origin/' + item.name,
      oid: item.oid, tracking: index ? [] : [item],
    }))
  }
  if (!isTauri()) throw new Error('请在 Windows 桌面应用中查看远程分支。')
  return invoke('git_remote_branches', { projectId, expected })
}

/** 仅由工作台的写入流程调用。原样传递切换成功后的警告或桌面端拒绝原因。 */
export async function switchGitBranch(projectId: string, request: BranchRequest): Promise<string | null> {
  if (previewGit || !isTauri()) throw new Error('浏览器只支持预览，请在桌面应用中新建或切换分支。')
  const { name, create, targetOid, expected } = request
  if (create ? targetOid !== null : !targetOid) throw new Error('分支目标与操作不符，请重新选择分支。')
  const { remoteRef, remoteOid } = request
  if (remoteRef !== undefined || remoteOid !== undefined) {
    if (!remoteRef?.startsWith('refs/remotes/') || !remoteOid) throw new Error('远程分支目标不完整，请重新选择。')
    return invoke('git_switch_tracking_branch', { projectId, expected, name, create, targetOid, remoteRef, remoteOid })
  }
  return invoke('git_switch_branch', { projectId, expected, name, create, targetOid })
}
