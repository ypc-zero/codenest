import type { DiscardBackup } from './gitDiscard'

/** 每个项目的每棵工作树保留最近八次未还原的丢弃。淘汰记录不会删除磁盘备份。 */
const historyLimit = 8
/** 存储被禁用或空间不足时，本次会话仍可查看路径。失败的删除也不能在刷新后立刻反复出现。 */
const unsaved = new Map<string, DiscardBackup[]>()

/** 根目录不同的关联工作树、指向同一目录的不同项目均隔离，避免分隔符碰撞。 */
export function discardHistoryKey(projectId: string, root: string) {
  return 'codenest-git-discard-v1:' + JSON.stringify([projectId, root])
}

/** 存储内容是非可信线索。只恢复三个非空字符串字段，完整路径不参与文件读取或写入。 */
function readStored(name: string): DiscardBackup[] {
  const data: unknown = JSON.parse(localStorage.getItem(name) ?? '[]')
  if (!Array.isArray(data)) return []
  const result: DiscardBackup[] = []
  for (const item of data) {
    if (!item || ![item.path, item.key, item.backup].every(value => typeof value === 'string' && value.trim())
      || result.some(entry => entry.key === item.key)) continue
    result.push({ path: item.path, key: item.key, backup: item.backup })
    if (result.length === historyLimit) break
  }
  return result
}

/** 重启后只按当前仓库恢复列表。存储异常不应阻断仓库加载或影响原有暂存操作。 */
export function discardHistory(name: string) {
  try {
    return unsaved.get(name) ?? readStored(name)
  } catch {
    return []
  }
}

/** 仅在实际写入回执完整匹配后调用。还原只移除对应原件，同名文件的其他备份仍保留。 */
export function recordDiscard(name: string, { path, key, backup }: DiscardBackup, restored: boolean) {
  const previous = discardHistory(name)
  const entries = restored
    ? previous.filter(entry => entry.key !== key || entry.path !== path || entry.backup !== backup)
    : [{ path, key, backup }, ...previous.filter(entry => entry.key !== key)].slice(0, historyLimit)
  try {
    if (entries.length) localStorage.setItem(name, JSON.stringify(entries))
    else localStorage.removeItem(name)
    unsaved.delete(name)
    return true
  } catch {
    unsaved.set(name, entries)
    return false
  }
}
