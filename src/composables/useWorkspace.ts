import { computed, ref, toRaw } from 'vue'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open, save } from '@tauri-apps/plugin-dialog'
import type { CloneResult } from '@/lib/gitClone'
import { selectedTree, type WorktreeEntry } from '@/lib/gitWorktrees'
import type { Action, Project, ScanProgress, Snapshot, Tool } from '@/lib/types'
import { previewAction, previewData } from '@/lib/preview'
import { storageKey } from '@/lib/storage'

/** 是否处于受控桌面 WebView，普通浏览器只能访问独立示例资料。 */
export const native = isTauri()
/** 浏览器预览与真实项目清单隔离，桌面端无需迁移示例数据。 */
const previewKey = native ? '' : storageKey('preview-v1')
/** 当前快照，仅在持久化成功后整体替换。 */
export const data = ref<Snapshot>({ schemaVersion: 1, projects: [], sources: [], groups: [], tools: [], settings: { theme: 'system', editorId: null, terminalId: null, refreshOnStart: false } })
/** 桌面端保留的最后一轮扫描，在页面重载后给出真实的范围、进度和取消状态。 */
interface ScanStatus {
  /** 同一编号随启动命令、进度和取消请求传递，上一轮迟到的事件不能影响下一轮。 */
  operationId: string
  /** 原生端启动时记录的范围，来源名称由已保存的规则决定。 */
  scope: string
  /** 原生端已经接到取消请求，但没有决定最终状态。 */
  cancelling: boolean
  /** 只包含已经提交的批次，重新载入时从该进度继续。 */
  progress: ScanProgress
}
/** 一次启动独占的控制信息，用对象身份隔离迟到的启动和取消回执。 */
interface ScanRequest {
  /** 发起请求的唯一编号，跨页面重载仍能识别原任务。 */
  operationId: string
  /** 全量刷新或本次指定的来源名称，多来源事件里的 source 只代表当前遍历的位置。 */
  scope: string
  /** 原生端确认启动后才可发送取消，否则启动时会清除过早写入的取消标志。 */
  started: boolean
  /** 从首次点击到终态事件之间保持为真，只有取消命令失败才允许重试。 */
  cancelling: boolean
}
/** 当前会话最近一次收到的终态统计，不进入工作区快照或本地存储。 */
interface ScanSummary extends ScanProgress {
  /** 发起扫描时的范围，避免把全量统计归给最后扫描的单个来源。 */
  scope: string
  /** 扫描本身的错误保留在 error 中，这里单独记录清单读取失败的原因。 */
  syncError: string
}
/** 新任务从空进度开始，不能沿用上次的来源、计数或取消结果。 */
const emptyScan: ScanProgress = { running: false, source: '', processed: 0, added: 0, existing: 0, skipped: 0, failed: 0, cancelled: false, error: '' }
/** 当前扫描进度，收到终态时原样保留原生端的完成或取消判定。 */
export const scan = ref<ScanProgress>({ ...emptyScan })
/** 仅在等待启动或扫描运行期间持有，终态事件到达时立刻失效。 */
const activeScan = ref<ScanRequest | null>(null)
/** 两处取消入口共享同一份请求状态，不受后续运行中事件影响。 */
export const scanCancelling = computed(() => activeScan.value?.cancelling ?? false)
/** 已收到终态，仍在等待此前的保存和最新清单读取完成，此时不能再取消。 */
export const scanSyncing = ref(false)
/** 在终态快照应用前继续阻止新扫描、克隆和导入。 */
export const scanBusy = computed(() => scan.value.running || scanSyncing.value)
/** 仅在终态的清单读取结束后更新，启动失败不会清空上一次结果。 */
export const lastScan = ref<ScanSummary | null>(null)
/** 尚未完成的资料提交数。 */
export const pending = ref(0)
/** 配置导入会替换整个清单，从排队到写回期间都不接受新的克隆确认。 */
const importing = ref(false)
/** 扫描状态由事件维护，最终互斥仍由原生端在执行前复核。 */
export const cloneBlocked = computed(() => scanSyncing.value ? '正在更新项目清单，请稍后再克隆。'
  : scan.value.running ? '正在扫描项目，请在扫描结束后再克隆。'
  : importing.value ? '正在导入配置，请在导入完成后再克隆。' : '')
/** 用户反馈；错误保留到手动关闭。 */
export const notice = ref<{ text: string; error: boolean; undo?: () => void } | null>(null)
/** 启动中的项目标识，避免双击重复启动。 */
export const launching = ref<string | null>(null)
/** 桌面数据库目录。 */
export const directory = ref('')
/** 序列化前端请求，避免异步返回覆盖更新的数据。 */
let queue: Promise<unknown> = Promise.resolve()
/** 成功消息延时关闭句柄。 */
let noticeTimer: ReturnType<typeof setTimeout> | undefined

/** 显示可读反馈，不输出内部请求和敏感参数。 */
export function notify(text: string, error = false, undo?: () => void) {
  clearTimeout(noticeTimer)
  notice.value = undo ? { text, error, undo } : { text, error }
  if (!error) noticeTimer = setTimeout(() => { notice.value = null }, undo ? 5000 : 3500)
}

/** 将可能为 Vue Proxy 的业务对象复制为可序列化普通对象。 */
export function clone<T>(value: T): T { return JSON.parse(JSON.stringify(toRaw(value))) as T }

/** 将写入和快照应用作为同一个任务排队。失败只交给当前调用者，不能阻塞后续保存。 */
function enqueue<T>(job: () => Promise<T>): Promise<T> {
  pending.value++
  /** 返回给当前调用者的真实结果，与只负责串行等待的队尾分离。 */
  const result = queue.then(job).finally(() => { pending.value-- })
  queue = result.then(() => undefined, () => undefined)
  return result
}

/** 提交有返回快照的操作，失败保留原状态和编辑输入。 */
function change(job: () => Promise<Snapshot>, message = ''): Promise<boolean> {
  return enqueue(async () => {
    try { data.value = await job(); if (message) notify(message); return true }
    catch (error) { notify(String(error), true); return false }
  })
}

/** 原生命令已完成添加，无需再次调用 add_project。异常留在弹窗内脱敏，避免把地址写进全局提示。 */
export function cloneProject(run: () => Promise<CloneResult>): Promise<CloneResult> {
  return enqueue(async () => {
    if (!native) throw new Error('请在桌面应用中克隆仓库。')
    if (cloneBlocked.value) throw new Error(cloneBlocked.value)
    /** 已经落盘的命令结果，即使清单写入失败也要交给完成页。 */
    const result = await run()
    if (result.added) {
      data.value = result.added.snapshot
      if (notice.value?.undo) notice.value = null
    }
    return result
  })
}

/** 读取刚提交的资料，避免在行内输入框失焦保存期间打开旧版本的完整表单。 */
export async function projectDraft(id: string): Promise<Project | null> {
  await queue
  const current = data.value.projects.find(project => project.id === id)
  return current ? clone(current) : null
}

/** 仅更新用户刚改过的字段，等前一次保存结束后再用最新快照组装完整资料。 */
export function saveProjectField(id: string, field: 'alias' | 'description', value: string) {
  return act(() => {
    const current = data.value.projects.find(project => project.id === id)
    if (!current) throw new Error('项目已移除，无法保存资料')
    return { type: 'save_project', project: { ...current, [field]: value } }
  })
}

/** 在队列内使用最新资料保存字段或修正路径。浏览器修改只保存到预览专用 localStorage。 */
export function act(request: Action | (() => Extract<Action, { type: 'save_project' | 'repair_project' }>), message = '已保存') {
  return change(async () => {
    const action = typeof request === 'function' ? request() : request
    const previous = data.value
    const next = native
      ? await invoke<Snapshot>('apply_action', { action: clone(action) })
      : previewAction(clone(previous), clone(action))
    if (!native) localStorage.setItem(previewKey, JSON.stringify(next))
    if (action.type === 'remove_projects') {
      // 实际恢复数据由后端持有，浏览器仅恢复本次操作前的演示资料。
      notify(message || '已移除管理记录', false, () => {
        notice.value = null
        void change(async () => {
          if (native) return invoke<Snapshot>('undo_removal')
          if (toRaw(data.value) !== next) throw new Error('清单已更新，无法撤销')
          localStorage.setItem(previewKey, JSON.stringify(previous))
          return previous
        }, '已撤销移除')
      })
    } else if (notice.value?.undo) notice.value = null
    return next
  }, typeof request !== 'function' && request.type === 'remove_projects' ? '' : message)
}

/** 初始化快照和扫描监听；返回监听清理函数。 */
export async function initialize(): Promise<() => void> {
  if (!native) {
    try { data.value = JSON.parse(localStorage.getItem(previewKey) || 'null') || previewData() }
    catch { data.value = previewData() }
    return () => {}
  }
  /** 先订阅再读状态，避免两步之间恰好结束时漏掉最后一批。只有启动查询期间暂存事件。 */
  const startup: { waiting: boolean; latest: ScanStatus | null } = { waiting: true, latest: null }
  const unlisten = await listen<ScanStatus>('scan-progress', event => {
    if (startup.waiting) startup.latest = event.payload
    else receiveScan(event.payload)
  })
  try {
    /** 终态优先于较早的进行中事件，旧任务的迟到消息不参与恢复。 */
    const saved = await invoke<ScanStatus | null>('scan_status')
    const early = startup.latest
    const resumed = !saved || (saved.progress.running && early?.operationId === saved.operationId) ? early : saved
    startup.waiting = false
    startup.latest = null
    activeScan.value = resumed?.progress.running ? {
      operationId: resumed.operationId, scope: resumed.scope, started: true, cancelling: resumed.cancelling || Boolean(saved?.cancelling),
    } : null
    scan.value = resumed?.progress ?? { ...emptyScan }
    // 状态读取在首次快照之前。若此时扫描才结束，事件会在这次读取之后再排队同步。
    if (!await change(() => invoke<Snapshot>('get_snapshot'))) throw new Error('本地数据库未能加载，请检查错误详情后重试')
    directory.value = await invoke<string>('data_directory')
    if (resumed && !resumed.progress.running) {
      lastScan.value = { ...resumed.progress, scope: resumed.scope, syncError: '' }
    }
    // 只有本次应用启动后尚未扫描，才允许按偏好自动刷新，避免页面重载重新启动刚取消的任务。
    if (!resumed && data.value.settings.refreshOnStart && (data.value.projects.length || data.value.sources.some(s => s.enabled))) void startScan()
    return unlisten
  } catch (error) {
    unlisten()
    throw error
  }
}

/** 选择一个现有目录，调用方根据表单用途设置标题并自行处理选择器异常。 */
export function chooseDirectory(title: string): Promise<string | null> {
  if (!native) return Promise.resolve(null)
  return open({ directory: true, multiple: false, title })
}

/** 选择目录或可执行程序；预览环境明确提示本机能力不可用。 */
export async function choosePath(folder = true): Promise<string | null> {
  if (!native) { notify('请在桌面应用中选择本机文件或目录', true); return null }
  try {
    if (folder) return await chooseDirectory('选择项目目录')
    return await open({ directory: false, multiple: false, title: '选择可执行程序', filters: [{ name: '可执行程序', extensions: ['exe'] }] })
  }
  catch (error) { notify(String(error), true); return null }
}

/** 列表和 Git 入口共用的路径修正。选择目录期间如有其他操作改换路径，拒绝覆盖新记录。 */
export async function repairProject(project: Project): Promise<boolean> {
  const { id, path: previous } = project
  const path = await choosePath()
  if (!path) return false
  return act(() => {
    if (data.value.projects.find(item => item.id === id)?.path !== previous) {
      throw new Error('项目已移除或路径已改变，请重新选择项目。')
    }
    return { type: 'repair_project', id, path }
  }, '路径已修正')
}

/** 添加或找到真实目录，返回可用于虚拟列表定位的项目标识；取消或失败返回空。 */
export async function addProject(): Promise<string | null> {
  const path = await choosePath()
  if (!path) return null
  let projectId: string | null = null
  await change(async () => {
    const result = await invoke<{ snapshot: Snapshot; projectId: string; created: boolean }>('add_project', { path })
    projectId = result.projectId
    notify(result.created ? '项目已添加' : '项目已存在，已定位到原记录')
    return result.snapshot
  })
  return projectId
}

/** 复用保存队列和项目去重。仅用户主动添加时才允许写入新记录。 */
export function openWorktreeProject(projectId: string, expected: string, entry: WorktreeEntry, add: boolean) {
  const selection = selectedTree(entry)
  return enqueue(async () => {
    const result = await invoke<{ snapshot: Snapshot; projectId: string; created: boolean }>('git_worktree_open',
      { projectId, expected, selection, add })
    data.value = result.snapshot
    if (result.created) notify('工作树已添加到项目列表。')
    return result.projectId
  })
}

/** 后台扫描的回执不能顶掉尚未由用户手动关闭的错误。 */
function notifyScan(text: string, error = false) {
  if (!notice.value?.error) notify(text, error)
}

/** 进度只更新计数。终态使本次请求失效，再按保存队列的顺序读取并展示实际结果。 */
function receiveScan({ operationId, progress }: ScanStatus) {
  /** 终态后忽略重复事件，避免重复读取或把已结束的扫描切回运行中。 */
  const request = activeScan.value
  if (!request || request.operationId !== operationId) return
  if (progress.running) { scan.value = progress; return }
  activeScan.value = null
  scanSyncing.value = true
  scan.value = progress
  void enqueue(async () => {
    /** 读取失败时保留原清单和真实扫描统计，不能把旧清单当作已更新来提示。 */
    let syncError = ''
    try { data.value = await invoke<Snapshot>('get_snapshot') }
    catch (error) { syncError = '更新项目清单失败：' + String(error) }
    lastScan.value = { ...progress, scope: request.scope, syncError }
    scanSyncing.value = false
    /** 清单同步失败优先提示，来源本身的错误仍可在最近扫描中回顾。 */
    const error = syncError || progress.error
    notifyScan(error || (progress.cancelled ? '扫描已取消，已导入项目保留' : `扫描完成：新增 ${progress.added} 项`), Boolean(error))
  })
}

/** 启动后台扫描并立即开放取消入口，避开尚未完成的克隆、导入和资料写入。 */
export async function startScan(sourceId: string | null = null) {
  if (!native) { notifyScan('浏览器为界面预览，请在桌面应用中扫描目录', true); return }
  if (scanBusy.value || importing.value || pending.value) return
  activeScan.value = {
    operationId: crypto.randomUUID(),
    scope: sourceId === null ? '全部来源' : data.value.sources.find(source => source.id === sourceId)?.name || '指定来源',
    started: false, cancelling: false,
  }
  /** 从 ref 取回同一个响应式对象，保证跨越异步边界后仍能按身份核对。 */
  const request = activeScan.value
  scan.value = { ...emptyScan, running: true }
  try { await invoke('start_scan', { sourceId, operationId: request.operationId }) }
  catch (error) {
    if (activeScan.value !== request) return
    activeScan.value = null
    scan.value = { ...emptyScan }
    notifyScan(String(error), true)
    return
  }
  // 极短的任务可能先收到终态事件，此时不能把挂起的取消发送给下一次扫描。
  if (activeScan.value !== request) return
  request.started = true
  if (request.cancelling) void sendScanCancellation(request)
}

/** 取消指令只表示请求已送达。刚好在收尾时被拒绝，则回读同一轮状态，避免把正常完成说成取消。 */
async function sendScanCancellation(request: ScanRequest) {
  try {
    const accepted = await invoke<boolean>('cancel_scan', { operationId: request.operationId })
    if (accepted !== false || activeScan.value !== request) return
    const latest = await invoke<ScanStatus | null>('scan_status')
    if (activeScan.value !== request) return
    if (latest?.operationId === request.operationId && !latest.progress.running) receiveScan(latest)
    else throw new Error('取消请求未送达，请核对当前扫描状态。')
  }
  catch (error) {
    if (activeScan.value !== request) return
    request.cancelling = false
    notifyScan(String(error), true)
  }
}

/** 同步登记第一次点击，若仍在启动则由本次启动回执补发，重复点击不再调用原生命令。 */
export async function cancelScan() {
  /** 只操作点击时的扫描，清单同步或空闲时均无可取消任务。 */
  const request = activeScan.value
  if (!request || request.cancelling) return
  request.cancelling = true
  if (request.started) await sendScanCancellation(request)
}

/** 解析项目覆盖或全局默认，只返回已启用工具。 */
export function defaultTool(project: Project, kind: 'editor' | 'terminal'): Tool | undefined {
  const id = kind === 'editor' ? project.editorId ?? data.value.settings.editorId : project.terminalId ?? data.value.settings.terminalId
  return data.value.tools.find(t => t.id === id && t.enabled && t.kind === kind)
}

/** 启动指定工具；真正的成功由系统进程创建结果决定。 */
export async function launch(project: Project, tool: Tool) {
  if (!native) { notify('界面预览不会启动本机程序，请使用桌面应用', true); return }
  if (launching.value) return
  launching.value = project.id
  try {
    const opened = await change(() => invoke<Snapshot>('open_project', { projectId: project.id, toolId: tool.id }), `已请求使用 ${tool.name} 打开项目`)
    // 后端可能在启动失败时已写回目录失效状态；无成功提示的读取会保留错误消息。
    if (!opened) await change(() => invoke<Snapshot>('get_snapshot'))
  }
  finally { launching.value = null }
}

/** 复制路径失败时保持错误可见。 */
export async function copyPath(path: string) { try { await navigator.clipboard.writeText(path); notify('路径已复制') } catch (error) { notify(`复制失败：${error}`, true) } }

/** 导出由原生对话框确认的位置。 */
export async function exportConfig() {
  if (!native) { notify('请在桌面应用中导出配置', true); return }
  try { const path = await save({ defaultPath: 'codenest-config.json', filters: [{ name: 'JSON 配置', extensions: ['json'] }] }); if (path) { await invoke('export_config', { path }); notify('配置已导出') } }
  catch (error) { notify(String(error), true) }
}

/** 导入仅返回待确认快照，不直接改写数据库。 */
export async function previewImport(): Promise<Snapshot | null> {
  // 演示环境只供体验确认流程，输入始终为内置示例，不读取用户文件。
  if (!native) return previewData()
  try { const path = await open({ multiple: false, filters: [{ name: 'JSON 配置', extensions: ['json'] }] }); return path ? await invoke<Snapshot>('preview_import', { path }) : null }
  catch (error) { notify(String(error), true); return null }
}

/** 保存用户确认过的导入内容，后端先备份再事务替换。 */
export async function importConfig(snapshot: Snapshot) {
  if (native) {
    if (importing.value || scanBusy.value) return false
    importing.value = true
    try {
      const saved = await change(() => invoke<Snapshot>('import_config', { data: snapshot }), '配置已导入，原配置已备份')
      if (saved) lastScan.value = null
      return saved
    }
    finally { importing.value = false }
  }
  return change(async () => {
    localStorage.setItem(previewKey, JSON.stringify(snapshot))
    return snapshot
  }, '已恢复浏览器示例资料')
}

/** 打开固定的应用数据目录。 */
export async function revealData() { try { await invoke('reveal_data') } catch (error) { notify(String(error), true) } }

/** 项目数量较少时也保持总数入口稳定。 */
export const favoriteCount = computed(() => data.value.projects.filter(p => p.favorite).length)
