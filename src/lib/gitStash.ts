import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitChange, type GitDiff } from './git'
import { validObjectId } from './gitTags'

/** Git 搁置选择由列表、槽位、对象三者共同确定，不能根据相似的说明自动替换。 */
export interface StashSource {
  /** 整个搁置列表的版本。 */ token: string
  /** Git reflog 的零基序号。 */ index: number
  /** 原始搁置提交的完整标识。 */ oid: string
}

/** 展示文字绝不用于拼接命令。 */
export interface StashEntry extends StashSource {
  /** Git 保存的说明。 */ subject: string
  /** 搁置记录的时间。 */ date: string
}

/** 每次打开仅允许执行一个入口对应的动作。 */
export type StashTarget = { kind: 'save' } | { kind: 'view'; entry: StashEntry } | { kind: 'resolve'; path: string }

/** 已确认的写入意图。保存和单文件处理各用独立预检令牌。 */
export type StashRequest = { expected: string } & (
  | { action: 'save'; paths: string[]; message: string; token: string }
  | { action: 'apply' | 'pop'; source: StashSource; restoreIndex: boolean }
  | { action: 'drop'; source: StashSource }
  | { action: 'resolve'; path: string; token: string }
)

/** 保存预检返回后端实际核对过的路径集合。 */
export interface SavePreview {
  /** 绑定选中的工作树文件、暂存区和栈。 */ token: string
  /** 将处理的文件。 */ paths: string[]
}

/** 冲突暂存必须区分删除和保留磁盘文件。 */
export interface ResolutionPreview {
  /** 包含本次所见磁盘内容的确认版本。 */ token: string
  /** 工作树中明确缺少文件。 */ deleted: boolean
  /** 需要人工复核的二进制文件。 */ binary: boolean
}

/** 仅在桌面中对已存项目操作，不接受目录路径作为项目身份。 */
function identity(projectId: string, expected: string) {
  if (previewGit || !isTauri() || !projectId || !expected) throw new Error('请在桌面工作台刷新仓库后重试。')
  return { projectId, expected }
}

/** 去掉说明等展示字段，仅向后端传递完整选择。 */
function sourceOf({ token, index, oid }: StashSource) {
  if (!token || !Number.isSafeInteger(index) || index < 0 || !validObjectId(oid)) throw new Error('搁置记录已失效，请刷新。')
  return { token, index, oid }
}

/** 只读清单。列表序号与 Git 一致，搜索后的行号不参与写入。 */
export async function loadStashes(projectId: string, expected: string): Promise<StashEntry[]> {
  if (previewGit) return []
  const { entries, token } = await invoke<{ token: string; entries: Omit<StashEntry, 'token'>[] }>(
    'git_stash_list', identity(projectId, expected))
  return entries.map(entry => ({ ...entry, ...sourceOf({ ...entry, token }) }))
}

/** 同一文件可同时出现在暂存与工作区两层，不能以路径去重。 */
export function stashFiles(projectId: string, expected: string, entry: StashEntry) {
  return invoke<GitChange[]>('git_stash_files', { ...identity(projectId, expected), source: sourceOf(entry) })
}

/** 传递原始变更记录，保留改名前的文件名。 */
export function stashDiff(projectId: string, expected: string, entry: StashEntry, change: GitChange) {
  return invoke<GitDiff>('git_stash_diff', { ...identity(projectId, expected), source: sourceOf(entry), change })
}

/** 不允许把未勾选任何项解释成默认搁置全部。 */
export async function previewSave(projectId: string, expected: string, paths: string[], message: string) {
  if (!paths.length) throw new Error('请先选择要搁置的文件。')
  const result = await invoke<SavePreview>('git_stash_preview', { ...identity(projectId, expected), paths, message })
  if (!result.token || !result.paths?.length) throw new Error('无法确认搁置范围，请刷新。')
  return result
}

/** 重新读取外部编辑器保存的结果，由后端确定是否允许暂存此路径。 */
export async function previewResolution(projectId: string, expected: string, path: string) {
  const result = await invoke<ResolutionPreview>('git_stash_resolve_preview', { ...identity(projectId, expected), path })
  if (!result.token || typeof result.deleted !== 'boolean' || typeof result.binary !== 'boolean') throw new Error('请重新核对冲突文件。')
  return result
}

/** 统一由工作台写锁调用。动作必须显式匹配，未知输入绝不会降级为删除。 */
export async function writeStash(projectId: string, request: StashRequest) {
  const id = identity(projectId, request.expected)
  switch (request.action) {
    case 'save':
      if (!request.token || !request.paths.length) break
      return invoke<string | null>('git_stash_save', { ...id, paths: request.paths, message: request.message, token: request.token })
    case 'apply':
    case 'pop':
      return invoke<string | null>('git_stash_apply', { ...id, source: sourceOf(request.source),
        dropAfter: request.action === 'pop', restoreIndex: request.restoreIndex })
    case 'drop':
      return invoke<string | null>('git_stash_drop', { ...id, source: sourceOf(request.source) })
    case 'resolve':
      if (!request.token || !request.path) break
      await invoke<void>('git_stash_resolve', { ...id, path: request.path, token: request.token })
      return null
  }
  throw new Error('未确认搁置操作，请重新选择。')
}
