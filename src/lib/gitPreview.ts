/** 仅供开发服务器显式开启的只读预览，不访问磁盘，也不接受写入。 */
import type { GitDiff, GitRepository } from './git'
import type { HistoryCommit, HistoryFile, HistoryRefs } from './gitHistory'
import type { AdvancePreview, IncomingComparison } from './gitAdvance'
import type { GitMergePreview } from './gitMerge'
import type { MergeRecovery } from './gitMergeRecovery'
import type { RecoveryPreview } from './gitRecoveryPreview'
import type { PushPreview } from './gitPush'
import type { GitDirectory, GitIdentity } from './gitSetup'
import type { FetchPreview, GitTracking } from './gitRemote'

/** 仅显式开发预览读取此参数，正式应用不会引入演示目录。 */
const setup = typeof window !== 'undefined' ? new URLSearchParams(window.location.search).get('setup') : null
/** 发布演示保留多个候选，便于检查手选目标与获取目标互不影响。 */
const publishSample = setup === 'publish' || setup === 'noUpstream'
/** 默认分叉演示的本地独有提交数，单向落后和同步时为零。 */
const localCount = setup === 'advance' || setup === 'sync' ? 0 : 2
/** 默认分叉演示的上游独有提交数，单向领先和同步时为零。 */
const upstreamCount = setup === 'push' || setup === 'sync' ? 0 : 3
/** 有效跟踪且双方各有独有提交时，为比较窗口提供同一张提交图上的完整端点。 */
const divergedSample = !!(localCount && upstreamCount) && !publishSample
  && !['unborn', 'empty', 'detached', 'gone', 'noRemote'].includes(setup ?? '')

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
  // 保留各层示例改动，便于确认备份待核对时仍能浏览文件，但不能暂存或提交。
  if (setup === 'recovery') return { ...repository, mergeState: { phase: 'recovery' } }
  if (setup !== 'unborn' && setup !== 'empty') return repository
  return { ...repository, headState: 'unborn', changes: setup === 'empty' ? [] : repository.changes.slice(-1) }
}

/** 备份核对演示覆盖等长修改、空文件和缺失，实际 HEAD 仍停在本地端。 */
export function previewRecovery(): MergeRecovery {
  return {
    version: 2, root: repository.root, token: 'preview-recovery', head: mergeOid, target: upstreamOid,
    commit: 'b4'.repeat(20), currentHead: mergeOid, indexStatus: 'changed',
    files: [
      { path: 'src/theme.css', before: 20, current: 20, status: 'changed' },
      { path: 'README.md', before: null, current: 11, status: 'added' },
      { path: 'src/old.css', before: 0, current: null, status: 'removed' },
      { path: 'src/base.css', before: 82, current: 82, status: 'same' },
      { path: 'docs/notes.md', before: null, current: null, status: 'absent' },
    ],
  }
}

/** 复用现场样本的原件，浏览器演示不读取用户的导出目录。 */
export function previewExportedRecovery(): RecoveryPreview {
  const { version, head, target, commit, files } = previewRecovery()
  return {
    version, head, target, commit, source: '演示目录/合并备份', token: 'preview-only', indexSize: 512,
    files: files.map(({ path, before }) => ({ path, size: before })),
  }
}

/** 演示按需读取备份到当前的方向，缺失与空内容分开说明。 */
export function previewRecoveryDiff(path: string): GitDiff {
  if (path === 'src/theme.css') return { kind: 'patch', content: '@@ -1 +1 @@\n-.row {height:24px;}\n+.row {height:28px;}' }
  if (path === 'README.md') return { kind: 'patch', content: '@@ -0,0 +1 @@\n+# CodeNest' }
  if (path === 'src/old.css') return { kind: 'notice', content: '备份是空文件，当前文件已删除。' }
  return { kind: 'notice', content: path === 'src/base.css' ? '文件内容相同。' : '备份与当前均缺失。' }
}

/** 仅模拟已经保存在本机的跟踪引用。分叉与缺失引用使用不同的演示状态。 */
export function previewTracking(): GitTracking {
  const { root, branch, headState } = previewRepository()
  /** 纯本地上游没有获取或推送目标，仍可从上游预览查看两侧。 */
  const local = setup === 'localUpstream'
  const state = headState !== 'branch' ? headState : setup === 'gone' ? 'gone'
    : setup === 'noRemote' || publishSample ? 'none' : 'tracking'
  const tracked = state === 'tracking' || state === 'gone'
  return {
    root, branch, headState, state, remotes: setup === 'noRemote' || local ? [] : ['origin', 'backup'],
    upstream: local ? 'integration' : tracked ? 'origin/main' : null, upstreamRemote: local ? '.' : tracked ? 'origin' : null,
    ahead: state === 'tracking' ? localCount : null,
    behind: state === 'tracking' ? upstreamCount : null,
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

/** 分叉和首次发布展示完整标识，其他已有演示沿用原有短标识。 */
function sampleOid(oid: string) {
  return publishSample || divergedSample ? oid : oid.slice(0, 8)
}

/** 本地的合并提交，也是分叉预览的本地端点。 */
const mergeOid = sampleOid('e897056124bac8d4cf3c043cbd91fc776fb4b87f')
/** 主题调整提交同时也是合并节点的第二个父提交。 */
const themeOid = sampleOid('a303ae4b9f9aaec3763e70dd76ec2b71ac75fe71')
/** 分叉的唯一共同祖先，也是首次发布时的根提交。 */
const rootOid = sampleOid('8646e0ceaebc65e5d8313b8fa9f5c8594ca79c93')
/** 上游调整行高后的固定端点。 */
const upstreamOid = sampleOid('de1d335b0133d6a912c77ec16051a888a932bf60')
/** 上游改名提交，保留中文原路径和目标路径。 */
const guideOid = sampleOid('8697f832ab5c39a39ca333686384e7df2a6336df')
/** 上游最早的独有提交，分叉时父提交恰为共同祖先。 */
const shortcutOid = sampleOid('5cc7f5914991475d85caf6543ad3b07eb98a375e')

/** 合并节点可切换父提交，并展示各自不同的补丁。 */
export const commits: HistoryCommit[] = [
  { oid: mergeOid, parents: [rootOid, themeOid], subject: '合并布局调整', author: '林知', date: '2026-12-28T14:40:00+08:00' },
  { oid: themeOid, parents: [rootOid], subject: '调整文件列表密度', author: '秦言', date: '2026-12-28T11:21:00+08:00' },
  { oid: rootOid, parents: [], subject: '初始化主题变量', author: '林知', date: '2026-12-27T10:00:00+08:00' },
]

/** 上游示例与本地历史分开保存，避免浏览历史时把上游独有提交展示在当前分支。 */
export const incomingCommits: HistoryCommit[] = [
  { oid: upstreamOid, parents: [guideOid], subject: '调整文件行高', author: '林知', date: '2026-12-29T11:24:00+08:00' },
  { oid: guideOid, parents: [shortcutOid], subject: '整理工作台使用指南', author: '秦言', date: '2026-12-29T10:45:00+08:00' },
  { oid: shortcutOid, parents: [setup === 'advance' ? mergeOid : rootOid], subject: '补充快捷键说明', author: '秦言', date: '2026-12-29T09:10:00+08:00' },
]

/** 演示中的两棵树包含修改、中文重命名与新增三种净变化。 */
export const incomingFiles: HistoryFile[] = [
  { path: 'src/theme.css', originalPath: null, status: 'M' },
  { path: 'docs/工作台指南.md', originalPath: 'docs/使用指南.md', status: 'R' },
  { path: 'docs/快捷键.md', originalPath: null, status: 'A' },
]

/** 仅演示数据模拟原生端签发的本地比较，两种预览入口共享相同的版本和基点。 */
function localComparison(range: IncomingComparison): IncomingComparison {
  return { head: range.target, target: range.head, base: range.base, version: 'preview-push' }
}

/** 显式演示场景可切换分叉、单向领先、单向落后和同步，但浏览器永远拿不到写入版本。 */
export function previewAdvance(): AdvancePreview {
  const { root, branch, upstream, ahead, behind } = previewTracking()
  if (!upstream || ahead === null || behind === null) throw new Error('当前分支没有可比较的上游。')
  /** 仅领先时，上游停在合并前的共同祖先。同步时两端都指向当前提交。 */
  const base = ahead ? rootOid : mergeOid
  /** 两个方向都取这对完整端点，分叉时支持无需重新预检的原地切换。 */
  const comparison = { head: mergeOid, target: behind ? upstreamOid : base, base, version: 'preview' }
  return {
    root, branch, upstream, ahead, behind, token: null,
    comparison, reverse: ahead && behind ? localComparison(comparison) : undefined,
    blockedReason: !behind ? '没有待引入的上游提交。'
      : ahead ? '分支已分叉，无法快进。请在终端核对两侧提交后处理。' : '浏览器演示只读，请在桌面应用中快进。',
  }
}

/** 开发浏览器在 ?previewGit=1 下用 merge 参数切换模拟结果。默认复现两边改动同一行的冲突。 */
export async function previewMerge(): Promise<GitMergePreview> {
  /** 样本端点只从上游预览取一次，切换浏览侧不会改变方向。 */
  const { root, branch, upstream, comparison: { head, target, base } } = previewAdvance()
  /** 受阻与没有具体路径的冲突都不提供清单，由结果类型决定如何解释。 */
  const sample = { root, branch, upstream, head, target, base, paths: [], truncated: false, reason: null }
  /** slow 给键盘取消和刷新留出操作时间，其他示例立即返回。 */
  const mode = new URLSearchParams(window.location.search).get('merge')
  if (mode === 'slow') await new Promise(resolve => setTimeout(resolve, 5000))
  if (mode === 'error') throw new Error('读取临时合并结果失败，请重新检查。')
  if (mode === 'blocked') return { ...sample, outcome: 'blocked', reason: '工作树中有未提交的改动。' }
  if (mode === 'clean' || mode === 'truncated') {
    return { ...sample, outcome: 'clean', paths: ['docs/工作台指南.md', 'docs/快捷键.md'], truncated: mode === 'truncated' }
  }
  return { ...sample, outcome: 'conflict', paths: mode === 'empty' ? [] : ['src/theme.css'] }
}

/** 使用相同的提交图反向比较。推送始终跟踪 origin，改选 backup 仅影响获取预检。 */
export function previewPush(): PushPreview {
  /** 沿用上游预览的两个固定端点和共同祖先，演示中也不会重新解析分支名。 */
  const { comparison, reverse, ...view } = previewAdvance()
  if (setup === 'localUpstream') throw new Error('上游是本地分支，没有可推送的远端目标。')
  return {
    ...view, remote: 'origin', destination: 'refs/heads/main', endpoint: previewFetch('origin').endpoint,
    comparison: reverse ?? localComparison(comparison), reverse: reverse ? comparison : undefined,
    blockedReason: '浏览器演示只读，不会连接远端。',
  }
}

/** 只读发布演示。拟设上游仅反映本轮选择，不假定远端分支存在与否，也不产生写入令牌。 */
export function previewPublish(remote: string): PushPreview {
  /** 只从本机演示的无上游分支和远端名单构造快照。 */
  const { root, branch, state, remotes } = previewTracking()
  if (state !== 'none' || !remotes.includes(remote)) throw new Error('当前分支或发布远端不可用。')
  return {
    root, branch, remote, upstream: remote + '/' + branch, destination: 'refs/heads/' + branch,
    endpoint: previewFetch(remote).endpoint, ahead: commits.length, behind: 0, token: null,
    comparison: {
      initial: true, head: '0'.repeat(40), base: '4b825dc642cb6eb9a060e54bf8d69288fbee4904',
      target: mergeOid, version: 'preview-publish-' + remote,
    },
    blockedReason: '浏览器演示只读，不会连接远端。',
  }
}

/** 按比较版本选择同一方向的分页、文件和补丁。首次发布包含根提交，文件来自已提交的最终树。 */
export function previewChanges(comparison: IncomingComparison) {
  if (comparison.initial && publishSample) {
    return {
      /** 从合并节点到根提交的全部历史。 */ commits,
      /** 空树到本地 HEAD 的样式文件，未跟踪的说明文件不在其中。 */ files: [{ ...incomingFiles[0], status: 'A' }],
      /** 使用完整文件的新增补丁，避免把本地改动层混入发布预览。 */ diff: () => addedTheme(40),
    }
  }
  /** 没有独有提交的方向既不列出其他历史，也不把对方的文件列为删除。 */
  const { ahead, behind } = previewTracking()
  if (comparison.version === 'preview-push') {
    return {
      /** 共同祖先及更早的提交不属于本地独有范围。 */ commits: commits.slice(0, ahead ?? 0),
      /** 本地两个提交最终只修改同一个样式文件。 */ files: ahead ? [incomingFiles[0]] : [],
      /** 整体差异从共同祖先开始，单次提交另由历史详情按父提交查询。 */ diff: () => patch(false),
    }
  }
  return { commits: behind ? incomingCommits : [], files: behind ? incomingFiles : [], diff: incomingDiff }
}

/** 模拟从空树添加样式文件的完整补丁，根提交与最终版本包含不同的行高。 */
function addedTheme(height: number): GitDiff {
  return { kind: 'patch', content: '@@ -0,0 +1,3 @@\n+:root {\n+  --row-height: ' + height + 'px;\n+}\n' }
}

/** 逐次提交与整批发布保持一致。根节点为 48，主题调整为 31，两个父提交比较到的最终行高都是 40。 */
export function committedTheme(oid: string, parent: string | null): GitDiff {
  if (!parent) return addedTheme(48)
  if (!publishSample && !divergedSample) return patch(parent === themeOid)
  return themeChange(parent === themeOid ? 31 : 48, oid === themeOid ? 31 : 40)
}

/** 对照所选路径显示匹配的只读补丁，不调用桌面服务。 */
export function incomingDiff(file: HistoryFile): GitDiff {
  if (file.originalPath) return { kind: 'patch', content: 'similarity index 100%\nrename from ' + file.originalPath + '\nrename to ' + file.path }
  if (file.status === 'A') return { kind: 'patch', content: '@@ -0,0 +1,2 @@\n+# 快捷键\n+按 Ctrl + Enter 提交暂存区。\n' }
  // 分叉的两侧从相同的 48px 开始，分别变为本地的 40px 和上游的 36px。
  return divergedSample ? themeChange(48, 36) : patch(true)
}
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
  return second ? themeChange(40, 31) : themeChange(48, 40)
}

/** 由同一样式表的两个版本构造演示补丁，提供给改动、历史与发布预览共用。 */
function themeChange(before: number, after: number) {
  return { kind: 'patch' as const, content: `@@ -6,3 +6,3 @@\n :root {\n-  --row-height: ${before}px;\n+  --row-height: ${after}px;\n }\n` }
}
