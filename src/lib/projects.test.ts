import { describe, expect, it } from 'vitest'
import { filterProjects, projectMark, projectName, projectPathLabel, projectRange, type Filters } from './projects'
import { previewData } from './preview'

/** 默认全部项目视图，用于检验真实搜索与排序语义。 */
const defaults: Filters = { view: 'all', query: '', source: '', status: 'all', sort: 'recent' }

describe('紧凑项目列表', () => {
  it('长路径保留盘符或共享主机，以及末两级目录', () => {
    expect(projectPathLabel('E:\\Code\\Personal\\codenest')).toBe('E:\\…\\Personal\\codenest')
    expect(projectPathLabel('\\\\nas\\shared\\src\\api')).toBe('\\\\nas\\…\\src\\api')
    expect(projectPathLabel('C:\\src\\api')).toBe('C:\\src\\api')
  })
  it('徽标优先显示别名，支持多词目录和中文', () => {
    const [project] = previewData().projects
    expect(projectMark(project)).toBe('CO')
    expect(projectMark({ ...project, alias: 'Code Nest' })).toBe('CN')
    expect(projectMark({ ...project, alias: '业务中台' })).toBe('业务')
  })
  it('区间多选遵循当前排序、包含首尾，忽略隐藏的项目', () => {
    const [a, b, c, d] = previewData().projects
    const visible = [d, a, c]
    expect(projectRange(visible, c.id, d.id)).toEqual([d.id, a.id, c.id])
    expect(projectRange(visible, d.id, a.id)).toEqual([d.id, a.id])
    expect(projectRange(visible, b.id, a.id)).toEqual([a.id])
    expect(projectRange(visible, a.id, b.id)).toEqual([])
  })
})

describe('项目检索与排序', () => {
  it('清空名称恢复目录名，自定义后按显示名称排序且原目录仍可搜索', () => {
    const [first, second] = previewData().projects
    first.alias = '  '
    expect(projectName(first)).toBe(first.name)
    first.alias = ' zebra '
    second.alias = 'alpha'
    expect(filterProjects([first, second], { ...defaults, sort: 'name' }).map(projectName)).toEqual(['alpha', 'zebra'])
    expect(filterProjects([first], { ...defaults, query: 'zebra codenest' })).toEqual([first])
  })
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
    expect(result.at(-1)?.name).toBe('codenest')
    expect(data.projects[0].name).toBe('codenest')
  })
})
