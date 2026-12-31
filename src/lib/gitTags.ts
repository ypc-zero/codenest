import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'

/** 引用原件和最终提交不同，附注标签不能用提交号判断是否被替换。 */
export interface GitTag {
  /** 不含 refs/tags/ 的完整标签名。 */ name: string
  /** 引用直接指向的对象，删除确认只绑定这个值。 */ oid: string
  /** 最终指向提交时可在历史中定位，树和文件对象没有对应提交。 */ commit: string | null
  /** 直接对象是否包含标签附注。 */ annotated: boolean
}

/** 创建可以从工作树当前提交或历史选择开始，删除必须保留完整的原始行。 */
export type TagTarget = { action: 'create'; commit?: string } | { action: 'delete'; tag: GitTag }

/** 发送前将目标冻结为确定的对象号，不在写入时重新推断 HEAD。 */
export interface TagRequest {
  /** 操作类型与后端命令一一对应。 */ action: 'create' | 'delete'
  /** 工作台读取的写入版本。 */ expected: string
  /** 标签短名，保留斜杠分组。 */ name: string
  /** 创建时为提交号，删除时为引用原件。 */ oid: string
}

/** Git 可能使用 SHA-1 或 SHA-256，只接受完整的非零对象号。 */
export function validObjectId(oid: string) {
  return /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(oid) && !/^0+$/.test(oid)
}

/** 本地即时提示，文件系统冲突、同名与实际合法性由 Rust 和系统 Git 最终核验。 */
export function tagProblem(name: string) {
  if (!name) return '请填写标签名。'
  if (/^[-/]|[\s\u0000-\u001f\u007f~^:?*[\]\\]|\.\.|@\{|^@$/u.test(name)
    || name.split('/').some(part => !part || part.startsWith('.') || part.endsWith('.') || /\.lock$/i.test(part))) {
    return '标签名不能包含空白、空路径段或 Git 保留字符。'
  }
  return ''
}

/** 只在用户展开或搜索时读取引用。读取失败不能伪装成空列表。 */
export async function loadGitTags(projectId: string, expected: string) {
  if (previewGit || !isTauri()) return []
  const rows = await invoke<GitTag[]>('git_tags', { projectId, expected })
  if (!Array.isArray(rows) || rows.some(row => !row.name || !validObjectId(row.oid)
    || typeof row.annotated !== 'boolean' || (row.commit !== null && !validObjectId(row.commit)))) {
    throw new Error('无法确认标签指向，请刷新仓库。')
  }
  return rows
}

/** 仅明确的创建或删除可进入桌面命令，任何不完整的请求都不能推断为删除。 */
export async function changeGitTag(projectId: string, request: TagRequest) {
  const { action, expected, name, oid } = request
  if (!isTauri() || previewGit || !expected || !name || !validObjectId(oid)
    || (action !== 'create' && action !== 'delete') || (action === 'create' && tagProblem(name))) {
    throw new Error('标签目标无效，请重新选择。')
  }
  return invoke<string | null>(action === 'create' ? 'git_create_tag' : 'git_delete_tag', { projectId, expected, name, oid })
}
