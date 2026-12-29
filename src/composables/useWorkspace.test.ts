import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open } from '@tauri-apps/plugin-dialog'
import type { ScanProgress, Snapshot } from '@/lib/types'
import { previewData } from '@/lib/preview'
import {
  act, addProject, cancelScan, cloneBlocked, cloneProject, data, importConfig, initialize, lastScan, launch,
  notice, notify, pending, projectDraft, repairProject, saveProjectField, scan, scanBusy, scanCancelling, scanSyncing, startScan,
} from './useWorkspace'

// 桌面命令由 Rust 测试覆盖。这里固定命令返回值，校验界面收到成功或失败后的状态。
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))
vi.mock('@tauri-apps/api/event', () => ({ listen: vi.fn() }))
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

/** 由测试决定原生回执的先后次序，不依赖真实目录、网络或定时延迟。 */
function delayed<T>() {
  /** 返回指定的启动、取消或快照结果。 */
  let finish!: (value: T) => void
  /** 在指定时刻模拟原生命令拒绝。 */
  let fail!: (reason: string) => void
  /** 与命令 mock 共享的单次回执。 */
  const promise = new Promise<T>((resolve, reject) => { finish = resolve; fail = reject })
  return { promise, finish, fail }
}

/** 读取最近一次真实启动命令生成的编号，避免测试为不同扫描复用常量。 */
function latestScanId(): string {
  const call = vi.mocked(invoke).mock.calls.filter(([name]) => name === 'start_scan').at(-1)
  return (call?.[1] as { operationId: string }).operationId
}

/** 经真实初始化注册的监听器分发扫描事件，默认模拟一次包含不同计数的正常完成。 */
function emitScan(update: Partial<ScanProgress> = {}, operationId = latestScanId()) {
  /** 全量扫描可以停在最后一个来源，不能据此推断扫描范围。 */
  const payload: ScanProgress = {
    running: false, source: '最后一个来源', processed: 16, added: 2, existing: 9,
    skipped: 4, failed: 1, cancelled: false, error: '', ...update,
  }
  /** 使用监听器收到的事件名和回调，避免绕过桌面订阅逻辑。 */
  const [event, receive] = vi.mocked(listen).mock.calls.at(-1)!
  expect(event).toBe('scan-progress')
  receive({ event, id: 1, payload: { operationId, progress: payload, scope: '全部来源', cancelling: false } })
}

/** 发出终态后通过工作区的读接口等待清单队列排空。 */
async function finishScan(update: Partial<ScanProgress> = {}) {
  vi.mocked(invoke).mockResolvedValueOnce(previewData())
  emitScan(update)
  await projectDraft('demo-0')
}

describe('扫描启动、取消与清单同步', () => {
  /** 每个用例均从同一份独立示例清单开始，不复用上一轮监听器。 */
  let unlisten: () => void

  beforeEach(async () => {
    vi.useFakeTimers()
    vi.resetAllMocks()
    notice.value = lastScan.value = null
    vi.mocked(listen).mockResolvedValue(vi.fn())
    vi.mocked(invoke).mockResolvedValueOnce(null).mockResolvedValueOnce(previewData()).mockResolvedValueOnce('示例数据目录')
    unlisten = await initialize()
    vi.mocked(invoke).mockClear()
  })

  afterEach(() => {
    unlisten()
    vi.clearAllTimers()
    vi.useRealTimers()
    expect(pending.value).toBe(0)
    expect(scanBusy.value).toBe(false)
    expect(scanCancelling.value).toBe(false)
  })

  it('启动时立即登记取消，运行进度和重复操作都不会新增请求，直到真实终态才解除互斥', async () => {
    /** 启动回执晚于用户点击和第一次进度。 */
    const starting = delayed<void>()
    vi.mocked(invoke).mockReturnValueOnce(starting.promise)
    /** 不等待启动，模拟来源设置和侧栏在同一轮内连续触发。 */
    const started = startScan('demo-source')
    expect(scan.value.running).toBe(true)
    await cancelScan()
    expect(scanCancelling.value).toBe(true)
    emitScan({ running: true, processed: 3 })
    await Promise.all([cancelScan(), startScan()])
    const operationId = latestScanId()
    expect(operationId).toMatch(/^[\da-f-]{36}$/)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('start_scan', { sourceId: 'demo-source', operationId })
    expect(scan.value.processed).toBe(3)
    starting.finish()
    await started
    await cancelScan()
    emitScan({ running: true, processed: 8 })
    expect(scanCancelling.value).toBe(true)
    expect(scan.value.cancelled).toBe(false)
    expect(cloneBlocked.value).toContain('扫描')
    expect(await importConfig(previewData())).toBe(false)
    expect(vi.mocked(invoke).mock.calls).toEqual([['start_scan', { sourceId: 'demo-source', operationId }], ['cancel_scan', { operationId }]])
    await finishScan({ cancelled: true })
    expect(notice.value?.text).toBe('扫描已取消，已导入项目保留')
    vi.advanceTimersByTime(5000)
    expect(notice.value).toBeNull()
    expect(lastScan.value).toMatchObject({
      scope: '本地项目', processed: 16, added: 2, existing: 9, skipped: 4, failed: 1, cancelled: true,
    })
    expect(cloneBlocked.value).toBe('')
  })

  it('启动失败撤回待发取消，保留上次摘要并可再次启动', async () => {
    await startScan()
    await finishScan()
    /** 启动被拒绝不能产生新的扫描统计。 */
    const previous = lastScan.value
    vi.mocked(invoke).mockRejectedValueOnce('没有可刷新的项目')
    await Promise.all([startScan(), cancelScan()])
    expect(scanBusy.value).toBe(false)
    expect(scanCancelling.value).toBe(false)
    expect(lastScan.value).toBe(previous)
    expect(notice.value).toEqual({ text: '没有可刷新的项目', error: true })
    await cancelScan()
    await startScan()
    expect(scan.value.running).toBe(true)
    expect(invoke).not.toHaveBeenCalledWith('cancel_scan', expect.anything())
    await finishScan()
    expect(notice.value?.text).toBe('没有可刷新的项目')
  })

  it('取消命令失败可以重试，命令成功后仍以正常完成事件为准', async () => {
    await startScan()
    vi.mocked(invoke).mockRejectedValueOnce('未能请求取消')
    await cancelScan()
    expect(scanCancelling.value).toBe(false)
    expect(scan.value.running).toBe(true)
    expect(notice.value).toEqual({ text: '未能请求取消', error: true })
    notice.value = null
    await cancelScan()
    expect(scanCancelling.value).toBe(true)
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['start_scan', 'cancel_scan', 'cancel_scan'])
    await finishScan()
    expect(lastScan.value).toMatchObject({ scope: '全部来源', cancelled: false })
    expect(notice.value).toEqual({ text: '扫描完成：新增 2 项', error: false })
  })

  it.each(['成功', '失败'])('旧启动迟到的%s回执既不补发取消也不打断下一次扫描', async result => {
    /** 极短任务的终态与清单都先于启动命令回执到达。 */
    const first = delayed<void>()
    vi.mocked(invoke).mockReturnValueOnce(first.promise)
    /** 第一轮还未确认启动即已登记取消。 */
    const previous = startScan()
    await cancelScan()
    await finishScan()
    await startScan()
    if (result === '成功') first.finish()
    else first.fail('过期启动错误')
    await previous
    expect(invoke).not.toHaveBeenCalledWith('cancel_scan', expect.anything())
    expect(scan.value.running).toBe(true)
    expect(scanCancelling.value).toBe(false)
    expect(notice.value?.error).toBe(false)
    await finishScan()
  })

  it('取消送达前已经完成则读取实际结果，随后收到同一终态也只同步一次', async () => {
    await startScan()
    const operationId = latestScanId()
    const progress = { ...scan.value, running: false, added: 23 }
    vi.mocked(invoke).mockResolvedValueOnce(false)
      .mockResolvedValueOnce({ operationId, progress, scope: '全部来源', cancelling: false })
      .mockResolvedValueOnce(previewData())
    await cancelScan()
    emitScan(progress)
    await projectDraft('demo-0')
    expect(lastScan.value).toMatchObject({ cancelled: false, added: 23 })
    expect(notice.value?.text).toBe('扫描完成：新增 23 项')
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['start_scan', 'cancel_scan', 'scan_status', 'get_snapshot'])
  })

  it('上一轮迟到的进度与终态不能抢走本轮正在运行的状态', async () => {
    await startScan()
    const previous = latestScanId()
    await finishScan()
    await startScan()
    expect(latestScanId()).not.toBe(previous)
    emitScan({ running: true, processed: 1 })
    emitScan({ running: true, processed: 999 }, previous)
    emitScan({ cancelled: true }, previous)
    expect(scan.value).toMatchObject({ running: true, processed: 1 })
    expect(pending.value).toBe(0)
    await finishScan()
  })

  it.each([true, false])('重载时恢复后台扫描，原生取消状态为 %s，不再触发启动刷新', async cancelling => {
    unlisten()
    const operationId = crypto.randomUUID()
    const snapshot = previewData()
    snapshot.settings.refreshOnStart = true
    const progress = { ...scan.value, running: true, processed: 128 }
    vi.mocked(invoke).mockResolvedValueOnce({ operationId, progress, scope: '重载前的来源', cancelling })
      .mockResolvedValueOnce(snapshot).mockResolvedValueOnce('重载数据目录')
    unlisten = await initialize()
    expect(scan.value.processed).toBe(128)
    expect(scanCancelling.value).toBe(cancelling)
    expect(cloneBlocked.value).toContain('正在扫描')
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['scan_status', 'get_snapshot', 'data_directory'])
    await cancelScan()
    if (cancelling) expect(invoke).not.toHaveBeenCalledWith('cancel_scan', expect.anything())
    else expect(invoke).toHaveBeenLastCalledWith('cancel_scan', { operationId })
    const final = previewData()
    final.projects[0].alias = '重载后已读回'
    vi.mocked(invoke).mockResolvedValueOnce(final)
    emitScan({ cancelled: true, processed: 130 }, operationId)
    await projectDraft('demo-0')
    expect(data.value).toEqual(final)
    expect(lastScan.value).toMatchObject({ scope: '重载前的来源', cancelled: true, processed: 130 })
  })

  it('监听已注册但状态尚未返回时收到终态，旧进行中回执不会让页面卡在取消入口', async () => {
    unlisten()
    const operationId = crypto.randomUUID()
    const snapshot = previewData()
    snapshot.settings.refreshOnStart = true
    const reading = delayed<unknown>()
    vi.mocked(invoke).mockReturnValueOnce(reading.promise).mockResolvedValueOnce(snapshot).mockResolvedValueOnce('重载数据目录')
    const reloading = initialize()
    await Promise.resolve()
    emitScan({ cancelled: true, processed: 30 }, operationId)
    reading.finish({ operationId, progress: { ...scan.value, running: true, processed: 16 }, scope: '全部来源', cancelling: false })
    unlisten = await reloading
    expect(lastScan.value).toMatchObject({ cancelled: true, processed: 30 })
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['scan_status', 'get_snapshot', 'data_directory'])
  })

  it('重载读到已完成记录只恢复摘要，成功替换配置后清除旧摘要', async () => {
    unlisten()
    const operationId = crypto.randomUUID()
    const snapshot = previewData()
    snapshot.settings.refreshOnStart = true
    const progress = { ...scan.value, running: false, processed: 100 }
    vi.mocked(invoke).mockResolvedValueOnce({ operationId, progress, scope: '已完成来源', cancelling: false })
      .mockResolvedValueOnce(snapshot).mockResolvedValueOnce('示例目录')
    unlisten = await initialize()
    expect(lastScan.value).toMatchObject({ scope: '已完成来源', processed: 100 })
    expect(notice.value).toBeNull()
    expect(vi.mocked(invoke).mock.calls).toHaveLength(3)
    vi.mocked(invoke).mockRejectedValueOnce('未能备份')
    expect(await importConfig(previewData())).toBe(false)
    expect(lastScan.value?.scope).toBe('已完成来源')
    vi.mocked(invoke).mockResolvedValueOnce(previewData())
    expect(await importConfig(previewData())).toBe(true)
    expect(lastScan.value).toBeNull()
  })

  it('首次启动按设置自动刷新，初始化异常释放已注册的监听器', async () => {
    unlisten()
    const releaseListener = vi.fn()
    vi.mocked(listen).mockResolvedValueOnce(releaseListener)
    vi.mocked(invoke).mockRejectedValueOnce('状态读取失败')
    await expect(initialize()).rejects.toThrow('状态读取失败')
    expect(releaseListener).toHaveBeenCalledTimes(1)
    const snapshot = previewData()
    snapshot.settings.refreshOnStart = true
    vi.mocked(invoke).mockResolvedValueOnce(null).mockResolvedValueOnce(snapshot).mockResolvedValueOnce('示例目录')
    unlisten = await initialize()
    expect(invoke).toHaveBeenLastCalledWith('start_scan', { operationId: expect.any(String), sourceId: null })
    await finishScan()
  })

  it('旧取消命令的迟到错误不撤销新任务的取消状态，也不覆盖提示', async () => {
    await startScan()
    /** 第一次取消命令在下一轮开始后才失败。 */
    const first = delayed<void>()
    vi.mocked(invoke).mockReturnValueOnce(first.promise)
    /** 不等待第一轮的取消回执，让真实终态先到达。 */
    const cancelling = cancelScan()
    await cancelScan()
    await finishScan()
    await startScan()
    await cancelScan()
    first.fail('过期取消错误')
    await cancelling
    expect(scanCancelling.value).toBe(true)
    expect(notice.value?.error).toBe(false)
    expect(vi.mocked(invoke).mock.calls.filter(([name]) => name === 'cancel_scan')).toHaveLength(2)
    await finishScan({ cancelled: true })
  })

  it('终态只读取一次清单，读取前不报完成，后续保存使用扫描同步后的最新项目', async () => {
    await startScan()
    /** 让清单保持未返回，验证终态和数据可用之间的窗口。 */
    const reading = delayed<Snapshot>()
    vi.mocked(invoke).mockReturnValueOnce(reading.promise)
    emitScan()
    emitScan({ running: true })
    emitScan()
    await Promise.all([startScan(), cancelScan()])
    expect(scanSyncing.value).toBe(true)
    expect(scan.value.running).toBe(false)
    expect(cloneBlocked.value).toContain('更新项目清单')
    expect(await importConfig(previewData())).toBe(false)
    expect(pending.value).toBe(1)
    expect(notice.value).toBeNull()
    expect(lastScan.value).toBeNull()
    /** 快照中有一条先前不存在的记录，资料保存必须等它入列。 */
    const refreshed = previewData()
    refreshed.projects.push({ ...refreshed.projects[0], id: 'new', name: '扫描新项目' })
    /** 保存后更新字段，不能被稍后返回的旧清单覆盖。 */
    const saved = structuredClone(refreshed)
    saved.projects.at(-1)!.alias = '新别名'
    vi.mocked(invoke).mockResolvedValueOnce(saved)
    /** 提交时项目仍未同步，实际组装字段时必须已经可读。 */
    const writing = saveProjectField('new', 'alias', '新别名')
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['start_scan', 'get_snapshot'])
    reading.finish(refreshed)
    expect(await writing).toBe(true)
    expect(invoke).toHaveBeenLastCalledWith('apply_action', { action: { type: 'save_project', project: saved.projects.at(-1) } })
    expect(data.value).toEqual(saved)
    expect(lastScan.value?.added).toBe(2)
  })

  it('扫描中的资料保存先落地，终态再读清单，保存错误不会被扫描完成提示覆盖', async () => {
    await startScan()
    /** 扫描不阻塞项目资料编辑，终态也不能越过尚未结束的保存。 */
    const saving = delayed<Snapshot>()
    /** 终态快照显示新项目状态，和保存前的快照可以区分。 */
    const refreshed = previewData()
    refreshed.projects[0].available = false
    vi.mocked(invoke).mockReturnValueOnce(saving.promise).mockResolvedValueOnce(refreshed)
    /** 本次保存会失败，错误应保持可见直到用户关闭。 */
    const writing = saveProjectField('demo-0', 'alias', '尚未写入')
    emitScan()
    await Promise.resolve()
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['start_scan', 'apply_action'])
    expect(pending.value).toBe(2)
    saving.fail('保存失败')
    expect(await writing).toBe(false)
    expect(await projectDraft('demo-0')).toEqual(refreshed.projects[0])
    expect(lastScan.value?.added).toBe(2)
    vi.advanceTimersByTime(5000)
    expect(notice.value).toEqual({ text: '保存失败', error: true })
  })

  it('读取失败时不报扫描成功，并提示当前项目清单未能更新', async () => {
    await startScan()
    vi.mocked(invoke).mockRejectedValueOnce('读取失败')
    emitScan()
    await projectDraft('demo-0')
    expect(notice.value).toEqual({ text: '更新项目清单失败：读取失败', error: true })
    expect(lastScan.value).toMatchObject({ added: 2, syncError: '更新项目清单失败：读取失败' })
  })

  it('清单同步失败仍保留实际终态、先前的清单和未关闭错误，下一轮扫描可以恢复', async () => {
    /** 失败时必须保留与界面编辑状态对应的原快照。 */
    const previous = data.value
    await startScan()
    notify('资料保存失败', true)
    vi.mocked(invoke).mockRejectedValueOnce('读取中断')
    emitScan({ error: '来源不可读', cancelled: true })
    await projectDraft('demo-0')
    expect(data.value).toBe(previous)
    expect(notice.value).toEqual({ text: '资料保存失败', error: true })
    expect(lastScan.value).toMatchObject({ syncError: '更新项目清单失败：读取中断', error: '来源不可读', cancelled: true })
    notice.value = null
    await startScan()
    await finishScan({ error: '扫描错误' })
    expect(notice.value).toEqual({ text: '扫描错误', error: true })
    expect(lastScan.value?.syncError).toBe('')
  })

  it('克隆、导入和保存排队期间，侧栏或命令面板不能抢先启动扫描', async () => {
    /** 只模拟已加入工作区队列的本地克隆回执，不与任何仓库交互。 */
    const cloning = cloneProject(async () => ({ target: '示例目录', added: null, warning: null }))
    await Promise.all([startScan(), cloning])
    vi.mocked(invoke).mockResolvedValueOnce(previewData()).mockResolvedValueOnce(previewData())
    /** 配置导入从提交时就拥有互斥权。 */
    const importing = importConfig(previewData())
    await Promise.all([startScan(), importing])
    /** 字段保存的最新快照应用前同样不接收新扫描。 */
    const saving = saveProjectField('demo-0', 'alias', '示例')
    await Promise.all([startScan(), saving])
    expect(vi.mocked(invoke).mock.calls.map(([name]) => name)).toEqual(['import_config', 'apply_action'])
    await startScan()
    expect(scan.value.running).toBe(true)
    await finishScan()
  })
})
