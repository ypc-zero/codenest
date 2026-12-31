import type { DiscardBackup } from './gitDiscard'

/** 每个项目的每棵工作树保留最近八次未还原的丢弃。淘汰记录不会删除磁盘备份。 */
const historyLimit = 8
/** 存储暂不可用时仅在内存中记录增减，恢复访问后与原列表合并，避免用空列表覆盖旧线索。 */
const unsaved = new Map<string, { added: DiscardBackup[]; removed: DiscardBackup[] }>()

/** 根目录不同的关联工作树、指向同一目录的不同项目均隔离，避免分隔符碰撞。 */
export function discardHistoryKey(projectId: string, root: string) {
  return 'codenest-git-discard-v1:' + JSON.stringify([projectId, root])
}

/** 同名文件可有多份原件，不同文件也不假设备份键全局唯一。 */
function sameBackup(left: DiscardBackup, right: DiscardBackup) {
  return left.key === right.key && left.path === right.path && left.backup === right.backup
}

/** 存储内容是非可信线索。只恢复三个非空字符串字段，完整路径不参与文件读取或写入。 */
function readStored(name: string): DiscardBackup[] {
  const data: unknown = JSON.parse(localStorage.getItem(name) ?? '[]')
  if (!Array.isArray(data)) return []
  const result: DiscardBackup[] = []
  for (const item of data) {
    if (!item || ![item.path, item.key, item.backup].every(value => typeof value === 'string' && value.trim())
      || result.some(entry => sameBackup(entry, item))) continue
    result.push({ path: item.path, key: item.key, backup: item.backup })
    if (result.length === historyLimit) break
  }
  return result
}

/** 恢复本次会话未能落盘的变化，保留之前未知的其他文件。读取失败必须明确区分于空列表。 */
function mergedHistory(name: string) {
  const { added = [], removed = [] } = unsaved.get(name) ?? {}
  const saved = readStored(name).filter(item => !removed.some(entry => sameBackup(entry, item))
    && !added.some(entry => sameBackup(entry, item)))
  return [...added, ...saved].slice(0, historyLimit)
}

/** 重启后只按当前仓库恢复列表。存储异常不应阻断仓库加载或影响原有暂存操作。 */
export function discardHistory(name: string) {
  try { return mergedHistory(name) } catch { return unsaved.get(name)?.added ?? [] }
}

/** 仅在实际写入回执完整匹配后调用。还原只移除对应原件，同名文件的其他备份仍保留。 */
export function recordDiscard(name: string, { path, key, backup }: DiscardBackup, restored: boolean) {
  const item = { path, key, backup }
  const { added = [], removed = [] } = unsaved.get(name) ?? {}
  const other = (entry: DiscardBackup) => !sameBackup(entry, item)
  unsaved.set(name, {
    added: (restored ? added.filter(other) : [item, ...added.filter(other)]).slice(0, historyLimit),
    removed: (restored ? [item, ...removed.filter(other)] : removed.filter(other)).slice(0, historyLimit),
  })
  try {
    const entries = mergedHistory(name)
    if (entries.length) localStorage.setItem(name, JSON.stringify(entries))
    else localStorage.removeItem(name)
    unsaved.delete(name)
    return true
  } catch {
    return false
  }
}
