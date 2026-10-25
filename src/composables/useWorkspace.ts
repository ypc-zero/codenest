import { computed, ref, toRaw } from 'vue'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import { open, save } from '@tauri-apps/plugin-dialog'
import type { Action, Project, ScanProgress, Snapshot, Tool } from '@/lib/types'
import { previewAction, previewData } from '@/lib/preview'

/** 是否处于受控桌面 WebView，普通浏览器只能访问独立示例资料。 */
export const native = isTauri()
/** 当前快照，仅在持久化成功后整体替换。 */
export const data = ref<Snapshot>({ schemaVersion: 1, projects: [], sources: [], groups: [], tools: [], settings: { theme: 'system', editorId: null, terminalId: null, refreshOnStart: false } })
/** 最近一次扫描事件。 */
export const scan = ref<ScanProgress>({ running: false, source: '', processed: 0, added: 0, existing: 0, skipped: 0, failed: 0, cancelled: false, error: '' })
/** 尚未完成的资料提交数。 */
export const pending = ref(0)
/** 用户反馈；错误保留到手动关闭。 */
export const notice = ref<{ text: string; error: boolean } | null>(null)
/** 启动中的项目标识，避免双击重复启动。 */
export const launching = ref<string | null>(null)
/** 桌面数据库目录。 */
export const directory = ref('')
/** 序列化前端请求，避免异步返回覆盖更新的数据。 */
let queue: Promise<unknown> = Promise.resolve()
/** 成功消息延时关闭句柄。 */
let noticeTimer: ReturnType<typeof setTimeout> | undefined

/** 显示可读反馈，不输出内部请求和敏感参数。 */
export function notify(text: string, error = false) {
  clearTimeout(noticeTimer); notice.value = { text, error }
  if (!error) noticeTimer = setTimeout(() => { notice.value = null }, 3500)
}

/** 将可能为 Vue Proxy 的业务对象复制为可序列化普通对象。 */
export function clone<T>(value: T): T { return JSON.parse(JSON.stringify(toRaw(value))) as T }

/** 提交有返回快照的操作，失败保留原状态和编辑输入。 */
async function change(job: () => Promise<Snapshot>, message = ''): Promise<boolean> {
  pending.value++
  const result = queue.then(async () => {
    try { data.value = await job(); if (message) notify(message); return true }
    catch (error) { notify(String(error), true); return false }
    finally { pending.value-- }
  })
  queue = result
  return result
}

/** 执行业务动作；浏览器修改只保存到预览专用 localStorage。 */
export function act(action: Action, message = '已保存') {
  return change(async () => {
    if (native) return invoke<Snapshot>('apply_action', { action: clone(action) })
    const next = previewAction(clone(data.value), clone(action))
    localStorage.setItem('fast-project-preview-v1', JSON.stringify(next))
    return next
  }, message)
}

/** 初始化快照和扫描监听；返回监听清理函数。 */
export async function initialize(): Promise<() => void> {
  if (!native) {
    try { data.value = JSON.parse(localStorage.getItem('fast-project-preview-v1') || 'null') || previewData() }
    catch { data.value = previewData() }
    return () => {}
  }
  const unlisten = await listen<ScanProgress>('scan-progress', event => {
    scan.value = event.payload
    if (!event.payload.running) {
      void change(() => invoke<Snapshot>('get_snapshot'))
      notify(event.payload.error || (event.payload.cancelled ? '扫描已取消，已导入项目保留' : `扫描完成：新增 ${event.payload.added} 项`), Boolean(event.payload.error))
    }
  })
  if (!await change(() => invoke<Snapshot>('get_snapshot'))) { unlisten(); throw new Error('本地数据库未能加载，请检查错误详情后重试') }
  directory.value = await invoke<string>('data_directory')
  if (data.value.settings.refreshOnStart && data.value.sources.some(s => s.enabled)) void startScan()
  return unlisten
}

/** 选择目录或可执行程序；预览环境明确提示本机能力不可用。 */
export async function choosePath(folder = true): Promise<string | null> {
  if (!native) { notify('请在桌面应用中选择本机文件或目录', true); return null }
  try { return await open({ directory: folder, multiple: false, title: folder ? '选择项目目录' : '选择可执行程序', filters: folder ? undefined : [{ name: '可执行程序', extensions: ['exe'] }] }) as string | null }
  catch (error) { notify(String(error), true); return null }
}

/** 添加一个真实项目，去重与规范化由 Rust 完成。 */
export async function addProject() { const path = await choosePath(); if (path) await act({ type: 'add_project', path }, '项目已添加') }

/** 启动后台扫描并立即展示忙碌状态。 */
export async function startScan(sourceId: string | null = null) {
  if (!native) { notify('浏览器为界面预览，请在桌面应用中扫描目录', true); return }
  if (scan.value.running) return
  scan.value = { running: true, source: '', processed: 0, added: 0, existing: 0, skipped: 0, failed: 0, cancelled: false, error: '' }
  try { await invoke('start_scan', { sourceId }) } catch (error) { scan.value.running = false; notify(String(error), true) }
}

/** 将取消请求传给正在运行的遍历任务。 */
export async function cancelScan() { try { await invoke('cancel_scan') } catch (error) { notify(String(error), true) } }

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
  try { await change(() => invoke<Snapshot>('open_project', { projectId: project.id, toolId: tool.id }), `已请求使用 ${tool.name} 打开项目`) }
  finally { launching.value = null }
}

/** 复制路径失败时保持错误可见。 */
export async function copyPath(path: string) { try { await navigator.clipboard.writeText(path); notify('路径已复制') } catch (error) { notify(`复制失败：${error}`, true) } }

/** 导出由原生对话框确认的位置。 */
export async function exportConfig() {
  if (!native) { notify('请在桌面应用中导出配置', true); return }
  try { const path = await save({ defaultPath: 'fast-project-config.json', filters: [{ name: 'JSON 配置', extensions: ['json'] }] }); if (path) { await invoke('export_config', { path }); notify('配置已导出') } }
  catch (error) { notify(String(error), true) }
}

/** 导入仅返回待确认快照，不直接改写数据库。 */
export async function previewImport(): Promise<Snapshot | null> {
  if (!native) { notify('请在桌面应用中导入配置', true); return null }
  try { const path = await open({ multiple: false, filters: [{ name: 'JSON 配置', extensions: ['json'] }] }); return path ? await invoke<Snapshot>('preview_import', { path }) : null }
  catch (error) { notify(String(error), true); return null }
}

/** 保存用户确认过的导入内容，后端先备份再事务替换。 */
export function importConfig(snapshot: Snapshot) { return change(() => invoke<Snapshot>('import_config', { data: snapshot }), '配置已导入，原配置已备份') }

/** 打开固定的应用数据目录。 */
export async function revealData() { try { await invoke('reveal_data') } catch (error) { notify(String(error), true) } }

/** 项目数量较少时也保持总数入口稳定。 */
export const favoriteCount = computed(() => data.value.projects.filter(p => p.favorite).length)
