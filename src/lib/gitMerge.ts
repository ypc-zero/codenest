import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'
import type { AdvancePreview, IncomingComparison } from './gitAdvance'

/** 桌面端核实本次合并的身份和固定标题后签发。界面只展示原文，不允许编辑后回传。 */
interface MergeConfirmation {
  /** 只用于普通合并，不能与比较版本或快进令牌互换。 */ token: string
  /** 后端生成的合并提交标题，独立于工作台的提交草稿。 */ message: string
  /** 将写入提交的作者姓名和邮箱。 */ author: string
  /** 将写入提交的提交者姓名和邮箱，可能与作者不同。 */ committer: string
}

/** 预计冲突时的独立确认。只允许启动合并，不能用于直接创建提交。 */
interface MergeStart {
  /** 本次发起令牌。 */ token: string
  /** 即将保存的原件及可能新增的路径。 */ paths: string[]
  /** 本工作树的明文备份目录。 */ backup: string
}

/** 上游并入当前分支的只读模拟，两种确认互斥。 */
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
  /** 旧版预检和只读结果可以省略此字段或返回 null。 */ confirmation?: MergeConfirmation | null
  /** 可保护的真实合并入口。 */ start?: MergeStart
}

/** 用户二次确认后冻结的写入参数，绝不透传整份预检或可编辑字段。 */
export interface MergeRequest {
  /** 打开上游预览时的工作树版本。 */ expected: string
  /** 主比较从本地 HEAD 指向固定上游，保留后端签发的跟踪版本。 */ comparison: IncomingComparison
  /** 来自本次合并预检的确认令牌。 */ token: string
  /** 明确区分启动冲突处理与创建无冲突提交。 */ start?: true
}

/** 合并命令的成功回执。附带警告时仍然已经创建提交。 */
interface MergeReceipt {
  /** 新建的本地双亲提交完整标识。 */ commit: string
  /** 需要用户核对的后续事项，无警告时为 null。 */ warning: string | null
}

/** 只检查展示串是否完整，具体身份由桌面端核实，前端不重写姓名或邮箱。 */
function completeIdentity(value: string) {
  return typeof value === 'string' && /^[^<>\r\n]*[^\s<>] <[^<>\s]+>$/.test(value)
}

/** IPC 字段可能缺失或类型不正确，降级为只读，仍保留干净结果和原生说明。 */
export function mergeConfirmation(result: GitMergePreview) {
  /** 只有明确返回的四项均完整，才有可供用户核对的提交。 */
  const info = result.confirmation
  if (result.start || result.outcome !== 'clean' || result.truncated !== false || !info
    || typeof info.token !== 'string' || !info.token.trim() || typeof info.message !== 'string' || !info.message.trim()
    || !completeIdentity(info.author) || !completeIdentity(info.committer)) return null
  return info
}

/** 发起前须展示完整影响范围，任何冲突路径缺失都只显示预检。 */
export function startConfirmation(result: GitMergePreview) {
  /** 原生签发的保护范围应覆盖所有冲突项。 */
  const info = result.start
  if (result.outcome !== 'conflict' || result.truncated !== false || result.confirmation || result.reason
    || !result.paths.length || typeof info?.token !== 'string' || !info.token.trim()
    || typeof info.backup !== 'string' || !info.backup.trim() || !Array.isArray(info.paths)
    || info.paths.some(p => typeof p !== 'string' || !p || p.includes('\0'))
    || !result.paths.every(p => info.paths.includes(p))) return null
  return info
}

/** 使用固定主方向发起真实合并，成功消息包含已核实的恢复目录。 */
export async function startGitMerge(projectId: string, { expected, comparison, token }: MergeRequest) {
  if (previewGit || !isTauri()) throw new Error('仅桌面应用可发起合并。')
  return invoke<string>('git_merge_start', { projectId, expected, comparison, token })
}

/** 无冲突合并提交入口。回执异常时结果未知，交给工作台读回核对，禁止补发。 */
export async function applyGitMerge(projectId: string, { expected, comparison, token }: MergeRequest): Promise<MergeReceipt> {
  if (previewGit || !isTauri()) throw new Error('仅桌面应用可创建本地合并提交。')
  /** 只传递已核对的快照，不传入草稿、身份、标题或用户指定的任意引用。 */
  const result = await invoke<MergeReceipt>('git_merge_apply', { projectId, expected, comparison, token })
  if (typeof result?.commit !== 'string' || !/^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i.test(result.commit)
    || result.commit.length !== comparison.head.length || /^0+$/.test(result.commit)
    || result.commit === comparison.head || result.commit === comparison.target
    || (result.warning !== null && typeof result.warning !== 'string')) {
    throw new Error('合并回执不完整，无法确认提交结果。')
  }
  return result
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
