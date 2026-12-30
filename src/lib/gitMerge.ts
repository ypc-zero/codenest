import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import type { AdvancePreview } from './gitAdvance'

/** 上游并入当前分支的只读模拟。结果不包含可执行的令牌或临时对象标识。 */
export interface GitMergePreview {
  /** 与本次上游预览完全一致的工作树根目录。 */ root: string
  /** 接收上游改动的当前本地分支。 */ branch: string
  /** 本机记录的上游分支，允许与当前分支不同名。 */ upstream: string
  /** 接收侧的完整 HEAD，也是干净合并计算净变动的起点。 */ head: string
  /** 来源侧的完整上游提交，不能随历史浏览方向改变。 */ target: string
  /** 原比较的唯一共同祖先，无法确定唯一基点时为 null。 */ base: string | null
  /** 以原生判定为准，路径为空时仍可能有冲突。 */ outcome: 'clean' | 'conflict' | 'blocked'
  /** 干净时列相对 HEAD 的预计净变动，冲突时仅列冲突路径，受阻时为空。 */ paths: string[]
  /** 为真时只展示了部分路径，列表长度不代表总数。 */ truncated: boolean
  /** 原生端给出的阻止原因或附加说明，无说明时为 null。 */ reason: string | null
}

/** 始终从上游预览取主范围，拒绝用推送预览或当前正在浏览的反向范围替代。 */
export async function previewGitMerge(projectId: string, expected: string, view: AdvancePreview): Promise<GitMergePreview> {
  /** 在异步调用之前固定响应必须匹配的工作树、分支、方向和基点。 */
  const { root, branch, upstream, comparison, reverse } = view
  /** HEAD 是接收侧，target 是来源侧。只从主比较取出这三个提交标识。 */
  const { head, target, base } = comparison
  if ('remote' in view || comparison.initial || !reverse || !view.ahead || !view.behind
    || reverse.head !== target || reverse.target !== head || reverse.base !== base || reverse.version === comparison.version) {
    throw new Error('请从分叉的上游预览发起合并预检。')
  }
  if (!previewGit && (!isTauri() || !expected.trim())) throw new Error('请在桌面应用中刷新工作树后重新预览。')
  /** 演示数据独立生成端点，走同一套响应校验，绝不回退到真实 IPC。 */
  const result = previewGit ? await (await import('./gitPreview')).previewMerge()
    : await invoke<GitMergePreview>('git_merge_preview', { projectId, expected, comparison })
  if (!result || result.root !== root || result.branch !== branch || result.upstream !== upstream
    || result.head !== head || result.target !== target || result.base !== base) {
    throw new Error('合并预检与当前工作树、分支或比较端点不一致，请重新预览。')
  }
  // 不信任 IPC 的静态类型。未知结果、错误的路径清单均不能降级显示为无冲突。
  if (!['clean', 'conflict', 'blocked'].includes(result.outcome) || typeof result.truncated !== 'boolean'
    || (result.reason !== null && typeof result.reason !== 'string') || !Array.isArray(result.paths)
    || result.paths.some(path => typeof path !== 'string' || !path || path.includes('\0'))
    || (result.outcome === 'blocked' && (result.paths.length || result.truncated))) {
    throw new Error('合并预检返回的数据不完整，无法判断是否有冲突。')
  }
  return result
}
