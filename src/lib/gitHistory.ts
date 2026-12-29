import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitDiff } from './git'

/** 本地 Git 保存的一条引用，包括上次获取的远端跟踪分支。 */
export interface HistoryRef {
  /** 完整引用名，用于无歧义地区分重名分支和标签。 */ name: string
  /** 面向用户的短名称。 */ label: string
  /** 本地分支、远端跟踪分支或标签。 */ kind: 'local' | 'remote' | 'tag'
  /** 引用指向的提交对象标识，附注标签解析至提交。 */ oid: string
}

/** 刷新时读取的引用快照，翻页沿用该快照中的完整对象标识。 */
export interface HistoryRefs {
  /** 当前工作树的提交，尚无提交时为空。 */ head: string | null
  /** 可筛选的分支和可显示的标签。 */ refs: HistoryRef[]
}

/** 提交列表的一行，父提交顺序用来绘制分叉和合并。 */
export interface HistoryCommit {
  /** 完整提交标识。 */ oid: string
  /** 当前历史中可追溯的父提交标识。 */ parents: string[]
  /** 单行提交标题。 */ subject: string
  /** 作者姓名。 */ author: string
  /** Git 返回的带时区日期。 */ date: string
}

/** 一页拓扑有序的提交，列表与提交图共用分页结果。 */
export interface HistoryPage {
  /** 按子提交在前的顺序排列的当前页。 */ commits: HistoryCommit[]
  /** 是否还有下一页可读。 */ hasMore: boolean
}

/** 提交相对某个父提交产生的一项文件改动。 */
export interface HistoryFile {
  /** 仓库根目录下的目标路径。 */ path: string
  /** 重命名或复制前的路径。 */ originalPath: string | null
  /** Git 的单字符变更类型。 */ status: string
}

/** 单次提交的完整说明及当前比较基准下的变更文件。 */
export interface CommitDetail {
  /** 被查看的提交标识。 */ oid: string
  /** 可选父提交，顺序与 Git 一致。 */ parents: string[]
  /** 当前比较使用的父提交，根提交时为空。 */ parent: string | null
  /** 包含标题与正文的提交说明。 */ message: string
  /** 相对于指定父提交的文件列表。 */ files: HistoryFile[]
}

/** 读取已保存项目所在工作树的 HEAD 和引用。 */
export async function loadHistoryRefs(projectId: string): Promise<HistoryRefs> {
  if (previewGit) return (await import('./gitPreview')).refs
  if (!isTauri()) throw new Error('请在 Windows 桌面应用中打开项目，查看本地提交历史。')
  return invoke('git_history_refs', { projectId })
}

/** 从固定的起始提交继续翻页，外部新提交在刷新后可见。 */
export function loadHistoryPage(projectId: string, tips: string[], offset: number, limit: number): Promise<HistoryPage> {
  if (previewGit) return import('./gitPreview').then(({ commits }) => ({
    commits: commits.filter((commit, index) => index > 0 || tips.includes(commit.oid)).slice(offset, offset + limit),
    hasMore: false,
  }))
  return invoke('git_history_page', { projectId, tips, offset, limit })
}

/** 读取提交说明与文件清单；合并提交可指定其中一个父提交。 */
export function loadCommitDetail(projectId: string, oid: string, parent: string | null): Promise<CommitDetail> {
  if (previewGit) return import('./gitPreview').then(({ commits, incomingCommits, incomingFiles }) => {
    const incoming = incomingCommits.findIndex(item => item.oid === oid)
    const commit = incoming >= 0 ? incomingCommits[incoming] : commits.find(item => item.oid === oid)!
    return { oid, parent: parent ?? commit.parents[0] ?? null, parents: commit.parents, message: commit.subject,
      files: incoming >= 0 ? [incomingFiles[incoming]] : [{ path: 'src/theme.css', status: commit.parents.length ? 'M' : 'A', originalPath: null }] }
  })
  return invoke('git_commit_detail', { projectId, oid, parent })
}

/** 仅在点击变更文件时读取该文件相对于所选父提交的补丁。 */
export function loadCommitDiff(projectId: string, oid: string, parent: string | null, file: HistoryFile): Promise<GitDiff> {
  if (previewGit) return import('./gitPreview').then(({ committedTheme, incomingCommits, incomingDiff }) =>
    incomingCommits.some(item => item.oid === oid) ? incomingDiff(file) : committedTheme(oid, parent))
  return invoke('git_commit_diff', { projectId, oid, parent, path: file.path, originalPath: file.originalPath })
}
