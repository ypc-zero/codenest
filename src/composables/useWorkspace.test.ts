import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import { previewData } from '@/lib/preview'
import { act, addProject, data, launch, notice, pending, projectDraft, repairProject, saveProjectField } from './useWorkspace'

// 桌面命令由 Rust 测试覆盖。这里固定命令返回值，校验界面收到成功或失败后的状态。
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), save: vi.fn() }))

describe('桌面命令结果与项目列表同步', () => {
  it('仅在移除成功后提供撤销，恢复结果取自后端', async () => {
    const original = previewData()
    vi.mocked(invoke).mockResolvedValueOnce({ ...original, projects: [] }).mockResolvedValueOnce(original)
    await act({ type: 'remove_projects', ids: original.projects.map(p => p.id) }, '已移除')
    expect(data.value.projects).toHaveLength(0)
    notice.value?.undo?.()
    await vi.waitFor(() => expect(pending.value).toBe(0))
    expect(invoke).toHaveBeenLastCalledWith('undo_removal')
    expect(data.value.projects).toEqual(original.projects)
    expect(notice.value?.undo).toBeUndefined()
  })

  beforeEach(() => {
    vi.useFakeTimers()
    vi.resetAllMocks()
    data.value = previewData()
    notice.value = null
  })

  afterEach(() => {
    vi.clearAllTimers()
    vi.useRealTimers()
  })

  it('连续保存别名、说明并打开表单时，后续操作使用队列中最新的资料', async () => {
    const first = previewData()
    const id = first.projects[0].id
    first.projects[0].alias = '新别名'
    const second = structuredClone(first)
    second.projects[0].description = '新说明'
    let finish!: (result: typeof first) => void
    const delayed = new Promise<typeof first>(resolve => { finish = resolve })
    vi.mocked(invoke).mockReturnValueOnce(delayed).mockResolvedValueOnce(second)

    const alias = saveProjectField(id, 'alias', '新别名')
    const description = saveProjectField(id, 'description', '新说明')
    const draft = projectDraft(id)
    await Promise.resolve()
    expect(invoke).toHaveBeenCalledTimes(1)
    finish(first)
    await Promise.all([alias, description])
    expect(invoke).toHaveBeenLastCalledWith('apply_action', {
      action: { type: 'save_project', project: second.projects[0] },
    })
    expect(await draft).toEqual(second.projects[0])
  })

  it('项目已被移除时，不用旧项目重新写入资料', async () => {
    const id = data.value.projects[0].id
    data.value.projects = []
    expect(await saveProjectField(id, 'alias', '过期')).toBe(false)
    expect(await projectDraft(id)).toBeNull()
    expect(invoke).not.toHaveBeenCalled()
  })

  it('修正路径保留原项目，取消或期间路径发生变化时不再覆盖', async () => {
    const item = data.value.projects[0]
    const snapshot = previewData()
    snapshot.projects[0].path = '新路径'
    vi.mocked(open).mockResolvedValueOnce(null).mockResolvedValue('新路径')
    vi.mocked(invoke).mockResolvedValueOnce(snapshot)
    expect(await repairProject(item)).toBe(false)
    const stale = repairProject(item)
    item.path = '已被另一个操作修正'
    expect(await stale).toBe(false)
    expect(invoke).not.toHaveBeenCalled()
    expect(await repairProject(item)).toBe(true)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('apply_action', { action: { type: 'repair_project', id: item.id, path: '新路径' } })
    expect(data.value.projects[0].path).toBe('新路径')
  })

  it('重复添加返回原标识，即使选择器返回的是不同路径拼写', async () => {
    const snapshot = previewData()
    const existing = snapshot.projects[0]
    const path = existing.path + '/.'
    vi.mocked(open).mockResolvedValue(path)
    vi.mocked(invoke).mockResolvedValue({ snapshot, created: false, projectId: existing.id })

    expect(await addProject()).toBe(existing.id)
    expect(invoke).toHaveBeenCalledWith('add_project', { path })
    expect(notice.value?.text).toContain('项目已存在')
  })

  it('启动失败后同步新的目录状态，同时保留用户可见的错误', async () => {
    const snapshot = previewData()
    snapshot.projects[0].available = false
    vi.mocked(invoke).mockRejectedValueOnce('项目目录不可用').mockResolvedValueOnce(snapshot)

    await launch(data.value.projects[0], data.value.tools[0])

    expect(invoke).toHaveBeenLastCalledWith('get_snapshot')
    expect(data.value.projects[0].available).toBe(false)
    expect(notice.value).toEqual({ text: '项目目录不可用', error: true })
  })
})
