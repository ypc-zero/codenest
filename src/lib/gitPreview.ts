/** 仅供开发服务器显式开启的只读预览，不访问磁盘，也不接受写入。 */
import type { GitRepository } from './git'
import type { HistoryCommit, HistoryRefs } from './gitHistory'
import type { GitDirectory, GitIdentity } from './gitSetup'
import type { FetchPreview, GitTracking } from './gitRemote'

/** 仅显式开发预览读取此参数，正式应用不会引入演示目录。 */
const setup = typeof window !== 'undefined' ? new URLSearchParams(window.location.search).get('setup') : null

/** 同一路径跨层展示，供核对「部分暂存」与层级标签。 */
export const repository: GitRepository = {
  root: '演示工作树', branch: 'main', headState: 'branch', writeToken: '',
  changes: [
    { path: 'src/theme.css', status: 'M', layer: 'staged', originalPath: null },
    { path: 'src/theme.css', status: 'M', layer: 'unstaged', originalPath: null },
    { path: 'README.md', status: '?', layer: 'untracked', originalPath: null },
  ],
}

/** 模拟普通目录、已有忽略文件及不可初始化的诊断状态。 */
export function previewDirectory(): GitDirectory | null {
  const kind = setup === 'existingIgnore' ? 'plain' : setup
  if (kind !== 'plain' && kind !== 'bare' && kind !== 'missingGit' && kind !== 'unavailable' && kind !== 'blocked') return null
  return {
    kind, path: 'D:/工作目录/示例项目', defaultBranch: 'main', token: 'preview', hasIgnore: setup === 'existingIgnore',
    message: kind === 'blocked' ? '目录中已有 Git 管理文件，请检查后重试。' : '',
  }
}

/** 用同一套工作台复现初始化前和首个提交前的页面，避免预览误发原生命令。 */
export function previewRepository(): GitRepository {
  if (previewDirectory()) throw new Error('当前目录没有可用的工作树。')
  if (setup === 'detached') return { ...repository, headState: 'detached', branch: commits[0].oid }
  if (setup !== 'unborn' && setup !== 'empty') return repository
  return { ...repository, headState: 'unborn', changes: setup === 'empty' ? [] : repository.changes.slice(-1) }
}

/** 仅模拟已经保存在本机的跟踪引用。分叉与缺失引用使用不同的演示状态。 */
export function previewTracking(): GitTracking {
  const { root, branch, headState } = previewRepository()
  const state = headState !== 'branch' ? headState : setup === 'gone' ? 'gone'
    : setup === 'noRemote' || setup === 'noUpstream' ? 'none' : 'tracking'
  const tracked = state === 'tracking' || state === 'gone'
  return {
    root, branch, headState, state, remotes: setup === 'noRemote' ? [] : ['origin', 'backup'],
    upstream: tracked ? 'origin/main' : null, upstreamRemote: tracked ? 'origin' : null,
    ahead: state === 'tracking' ? 2 : null, behind: state === 'tracking' ? 3 : null,
  }
}

/** 虚构的服务器仅供核对排版，预览模式不能确认访问。 */
export function previewFetch(remote: string): FetchPreview {
  return {
    root: repository.root, remote, endpoint: remote === 'origin' ? 'HTTPS · git.example' : 'SSH · backup.example',
    scope: '所有分支', token: 'preview',
  }
}

/** 演示已配置和缺失身份两种状态。 */
export function previewIdentity(): GitIdentity {
  const missing = setup === 'unborn' || setup === 'empty'
  return {
    root: repository.root, token: 'preview', warning: null,
    name: missing ? '' : '林知', email: missing ? '' : 'lin@example.invalid',
    nameScope: missing ? 'none' : 'global', emailScope: missing ? 'none' : 'local',
  }
}

/** 合并节点可切换父提交，并展示各自不同的补丁。 */
export const commits: HistoryCommit[] = [
  { oid: 'e8970561', parents: ['8646e0ce', 'a303ae4b'], subject: '合并布局调整', author: '林知', date: '2026-12-28T14:40:00+08:00' },
  { oid: 'a303ae4b', parents: ['8646e0ce'], subject: '调整文件列表密度', author: '秦言', date: '2026-12-28T11:21:00+08:00' },
  { oid: '8646e0ce', parents: [], subject: '初始化主题变量', author: '林知', date: '2026-12-27T10:00:00+08:00' },
]
/** 模拟主分支与一个远端跟踪分支。 */
export const refs: HistoryRefs = {
  head: commits[0].oid,
  refs: [
    { kind: 'local', label: 'main', name: 'refs/heads/main', oid: commits[0].oid },
    { kind: 'remote', label: 'origin/ui', name: 'refs/remotes/origin/ui', oid: commits[1].oid },
  ],
}

/** 文件差异包含两套独立的内容，用于验证选中层和父提交变更。 */
export function patch(second: boolean) {
  const [before, after] = second ? [40, 31] : [48, 40]
  return { kind: 'patch' as const, content: `@@ -6,3 +6,3 @@\n :root {\n-  --row-height: ${before}px;\n+  --row-height: ${after}px;\n }\n` }
}
