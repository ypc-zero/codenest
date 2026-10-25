import { describe, expect, it } from 'vitest'
import { filterProjects, type Filters } from './projects'
import { previewData } from './preview'

/** 默认全部项目视图，用于检验真实搜索与排序语义。 */
const defaults: Filters = { view: 'all', query: '', source: '', status: 'all', sort: 'recent' }

describe('项目检索与排序', () => {
  it('多词跨字段匹配，英文忽略大小写', () => {
    const data = previewData()
    expect(filterProjects(data.projects, { ...defaults, query: 'ORDER 业务' }).map(p => p.name)).toEqual(['order-service'])
    expect(filterProjects(data.projects, { ...defaults, query: 'ORDER 不存在' })).toHaveLength(0)
  })
  it('分组、收藏、来源与目录状态共同生效', () => {
    const data = previewData()
    expect(filterProjects(data.projects, { ...defaults, view: 'work', source: 'demo-source' })).toHaveLength(2)
    expect(filterProjects(data.projects, { ...defaults, view: 'favorites', status: 'missing' })).toHaveLength(0)
    expect(filterProjects(data.projects, { ...defaults, status: 'missing' })[0].name).toBe('legacy-tools')
  })
  it('未打开项目排在最后，不修改原数组', () => {
    const data = previewData(); data.projects[0].lastOpened = 0
    const result = filterProjects(data.projects, defaults)
    expect(result.at(-1)?.name).toBe('fast-project')
    expect(data.projects[0].name).toBe('fast-project')
  })
})
