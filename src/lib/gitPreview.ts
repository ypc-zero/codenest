/** 仅供开发服务器显式开启的只读预览，不访问磁盘，也不接受写入。 */
import type { GitRepository } from './git'
import type { HistoryCommit, HistoryRefs } from './gitHistory'

/** 同一路径跨层展示，供核对「部分暂存」与层级标签。 */
export const repository: GitRepository = {
  root: '演示工作树', branch: 'main', headState: 'branch', writeToken: '',
  changes: [
    { path: 'src/theme.css', status: 'M', layer: 'staged', originalPath: null },
    { path: 'src/theme.css', status: 'M', layer: 'unstaged', originalPath: null },
    { path: 'README.md', status: '?', layer: 'untracked', originalPath: null },
  ],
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
