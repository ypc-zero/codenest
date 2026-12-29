import type { Project } from './types'

/** 复用旧配置的自定义名称字段，空白值始终回退到磁盘目录名。 */
export function projectName(project: Project): string {
  return project.alias.trim() || project.name
}

/** 缩短长路径时保留盘符（或 UNC 主机名）及末两级目录。原路径仍供复制和悬停查看。 */
export function projectPathLabel(path: string): string {
  const parts = path.split(/[\\/]+/).filter(Boolean)
  if (parts.length <= 3) return path
  const separator = path.includes('\\') ? '\\' : '/'
  const prefix = path.slice(0, path.indexOf(parts[0]))
  return prefix + [parts[0], '…', ...parts.slice(-2)].join(separator)
}

/** 用分词首字母作为项目徽标。中文名和不含分隔符的名称取前两个字符。 */
export function projectMark(project: Project): string {
  const name = projectName(project)
  const parts = name.split(/[\s._-]+/).filter(Boolean)
  const chars = parts.length > 1 ? parts.slice(0, 2).map(part => Array.from(part)[0]) : Array.from(name).slice(0, 2)
  return chars.join('').toUpperCase()
}

/** 从当前可见顺序取含首尾的区间。筛选后锚点失效时只选本次点击的项目。 */
export function projectRange(projects: Project[], anchor: string, target: string): string[] {
  const end = projects.findIndex(project => project.id === target)
  if (end < 0) return []
  const start = projects.findIndex(project => project.id === anchor)
  if (start < 0) return [target]
  return projects.slice(Math.min(start, end), Math.max(start, end) + 1).map(project => project.id)
}

/** 列表筛选状态，各条件以 AND 组合。 */
export interface Filters {
  /** all、favorites、ungrouped 或分组标识。 */ view: string
  /** 多词搜索文本。 */ query: string
  /** 来源标识，空字符串表示全部。 */ source: string
  /** all、available 或 missing。 */ status: string
  /** recent、oldest、name 或 name-desc。 */ sort: string
}

/** 搜索四类业务字段，多词可命中不同字段；稳定排序避免虚拟列表抖动。 */
export function filterProjects(projects: Project[], filters: Filters): Project[] {
  const terms = filters.query.trim().toLocaleLowerCase().split(/\s+/).filter(Boolean)
  return projects.filter(p => {
    if (filters.view === 'favorites' && !p.favorite) return false
    if (filters.view === 'ungrouped' && p.groupId) return false
    if (!['all', 'favorites', 'ungrouped'].includes(filters.view) && p.groupId !== filters.view) return false
    if (filters.source && !p.sourceIds.includes(filters.source)) return false
    if (filters.status === 'available' && !p.available || filters.status === 'missing' && p.available) return false
    const text = [p.name, p.alias, p.description, p.path].join(' ').toLocaleLowerCase()
    return terms.every(term => text.includes(term))
  }).sort((a, b) => {
    const nameOrder = projectName(a).localeCompare(projectName(b), 'zh-CN') || a.id.localeCompare(b.id)
    if (filters.sort === 'name') return nameOrder
    if (filters.sort === 'name-desc') return -nameOrder
    if (!a.lastOpened && b.lastOpened) return 1
    if (a.lastOpened && !b.lastOpened) return -1
    return (filters.sort === 'oldest' ? a.lastOpened - b.lastOpened : b.lastOpened - a.lastOpened) || nameOrder
  })
}
