import type { GitRepository } from './git'

/** 标签只持有最近读到的分支和文件数，完整文件列表与写入令牌始终归工作台管理。 */
export interface GitTabStatus {
  /** 同一工作树内的子目录共用分支与索引。 */ root: string
  /** 分支名或分离 HEAD 的短提交标识。 */ branch: string
  /** 用于区分空仓库与分离 HEAD 的提示。 */ headState: GitRepository['headState']
  /** 按当前路径去重，部分暂存的文件只计一次。 */ changed: number
  /** 以发起查询的先后顺序裁决迟到的后台标签响应。 */ sequence: number
}

/** 从本次真实查询直接派生标签，无需为标签启动额外 Git 进程。 */
export function summarizeGitTab(repository: GitRepository, sequence: number): GitTabStatus {
  const { root, branch, headState, changes } = repository
  return { root, branch, headState, sequence, changed: new Set(changes.map(change => change.path)).size }
}

/** 只同步已打开且已识别为同一工作树的标签。错误只清除出错入口，不影响同树其他项目。 */
export function updateGitTabs(tabs: Map<string, GitTabStatus>, id: string, incoming: GitTabStatus | null) {
  if (!incoming) {
    tabs.delete(id)
    return
  }
  let latest = incoming
  for (const tab of tabs.values()) {
    if (tab.root === incoming.root && tab.sequence > latest.sequence) latest = tab
  }
  tabs.set(id, latest)
  for (const [key, tab] of tabs) {
    if (tab.root === latest.root && tab.sequence < latest.sequence) tabs.set(key, latest)
  }
}

/** 提供完整分支和文件数给鼠标提示与读屏工具，区分未提交的文件和未发送的说明。 */
export function describeGitTab(status?: GitTabStatus) {
  if (!status) return ''
  const state = status.headState === 'detached' ? '分离 HEAD' : status.headState === 'unborn' ? '尚无提交' : '分支'
  const changes = status.changed ? `${status.changed} 个文件有未提交改动` : '工作区干净'
  return `${state} · ${status.branch}，${changes}`
}
