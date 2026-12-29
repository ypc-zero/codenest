import { describe, expect, it } from 'vitest'
import { previewAction, previewData } from './preview'

/** 设置弹窗的浏览器预览也应遵循已保存快照的来源规则。 */
describe('浏览器预览的来源管理', () => {
  it('保存深度不会覆盖移除项目时产生的忽略项，恢复操作仅解除忽略', () => {
    const initial = previewData()
    const [project] = initial.projects
    const [source] = initial.sources
    const removed = previewAction(initial, { type: 'remove_projects', ids: [project.id] })
    const saved = previewAction(removed, { type: 'save_source', source: { ...source, depth: 4 } })
    expect(saved.sources[0].depth).toBe(4)
    expect(saved.sources[0].ignored).toEqual([project.path])
    expect(initial.sources[0].ignored).toEqual([])
    const restored = previewAction(saved, { type: 'restore_ignored', id: source.id, path: project.path })
    expect(restored.sources[0].ignored).toEqual([])
    expect(restored.projects.some(p => p.id === project.id)).toBe(false)
  })

  it('仅清除来源独占记录，手动添加与多来源项目仍然保留', () => {
    const initial = previewData()
    const [source] = initial.sources
    initial.projects[0].manual = true
    initial.projects[1].sourceIds.push('other')
    const removed = previewAction(initial, { type: 'remove_source', id: source.id, remove_projects: true })
    expect(removed.projects.map(p => p.id)).toEqual(initial.projects.slice(0, 2).map(p => p.id))
    expect(removed.projects.map(p => p.sourceIds)).toEqual([[], ['other']])
    const kept = previewAction(initial, { type: 'remove_source', id: source.id, remove_projects: false })
    expect(kept.projects).toHaveLength(initial.projects.length)
    expect(kept.projects.every(p => !p.sourceIds.includes(source.id))).toBe(true)
  })
})
