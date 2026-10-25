import type { Project } from './types'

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
    const nameOrder = a.name.localeCompare(b.name, 'zh-CN') || a.id.localeCompare(b.id)
    if (filters.sort === 'name') return nameOrder
    if (filters.sort === 'name-desc') return -nameOrder
    if (!a.lastOpened && b.lastOpened) return 1
    if (a.lastOpened && !b.lastOpened) return -1
    return (filters.sort === 'oldest' ? a.lastOpened - b.lastOpened : b.lastOpened - a.lastOpened) || nameOrder
  })
}
