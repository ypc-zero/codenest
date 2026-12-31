import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitChange, type GitDiff } from './git'
import type { DiffRow } from './gitDiff'

/** 一个可操作的行号槽。块头映射到整块的增删行，正文只映射到自身。 */
export interface PartialControl {
  /** 屏幕阅读器和鼠标悬停时显示的操作目标，区分左右同号的增删行。 */ label: string
  /** 始终按原始补丁顺序排列，不含上下文、文件头或换行标记。 */ lines: number[]
}

/** 普通文本修改才可精细暂存，仍保留其他类型文件原有的整文件操作和只读展示。 */
export function partialUnavailable(change: GitChange, diff: GitDiff, rows: DiffRow[] | null) {
  if (change.status === 'U' || (diff.kind === 'patch' && /^@@@ /m.test(diff.content))) return '冲突文件请先解决冲突。'
  if (change.status === 'D') return '删除文件只能整文件操作。'
  if (change.status === 'R' || change.status === 'C' || change.originalPath) return '重命名或复制的文件只能整文件操作。'
  if (diff.kind === 'binary' || diff.content.includes('\0') || /^(Binary files .* differ|GIT binary patch)/m.test(diff.content)) return '二进制文件无法按块或按行选择。'
  if (change.layer === 'untracked' || (change.status !== 'M' && !(change.layer === 'staged' && change.status === 'A'))) return '仅支持已跟踪文件的文本改动。'
  if (diff.kind === 'large' || (diff.kind === 'patch' && diff.content && !rows)) return '差异过大，请使用整文件操作。'
  if (diff.kind !== 'patch' || !rows?.some(row => row.patchLine !== undefined)) return '没有可单独选择的文本改动。'
  return ''
}

/** 一次遍历构建选择表，键是预览行下标。相同行号或相同内容的行仍可分别切换。 */
export function partialControls(rows: DiffRow[]) {
  const controls = new Map<number, PartialControl>()
  let block: PartialControl | undefined
  rows.forEach((row, index) => {
    if (row.hunk === undefined) return
    if (row.kind === 'hunk') {
      block = { label: '选择第 ' + (row.hunk + 1) + ' 块', lines: [] }
      controls.set(index, block)
    } else if (row.patchLine !== undefined && block) {
      block.lines.push(row.patchLine)
      const side = row.kind === 'del' ? '删除' : '新增'
      controls.set(index, { label: '选择' + side + '行 ' + row.number, lines: [row.patchLine] })
    }
  })
  return controls
}

/** 块内部分选择时读取混合状态，继续点选会补齐整块，再点一次清除整块。 */
export function checkedLines(lines: number[], selected: Set<number>) {
  if (!lines.some(line => selected.has(line))) return false
  return lines.every(line => selected.has(line)) || 'mixed'
}

/** 传给差异预览的只读展示状态；选择与待确认令牌由工作台统一持有。 */
export interface PartialSelection {
  /** 与行号槽同源的解析结果，避免选择变化时重复解析补丁。 */ rows: DiffRow[]
  /** 块头与增删行的选择入口。 */ controls: Map<number, PartialControl>
  /** 可跨块、跨非连续行选择，块头本身不计入数量。 */ selected: Set<number>
  /** Tab 在差异区只停一次，方向键负责在各可选行间移动。 */ focus: number
  /** 确认弹窗内只展示已选行，原差异中的行号保持不变。 */ readonly?: boolean
}

/** 方向键仅遍历可操作行，首尾停止，不把元数据或上下文变成焦点。 */
export function nextPartialFocus(controls: PartialSelection['controls'], current: number, key: string) {
  const order = [...controls.keys()]
  const position = order.indexOf(current)
  if (key === 'Home') return order[0]
  if (key === 'End') return order[order.length - 1]
  if (key === 'ArrowUp') return order[position - 1] ?? current
  if (key === 'ArrowDown') return order[position + 1] ?? current
}

/** 统一补丁中的绝对行范围，含 start、不含 end。一个范围不能跨越块头。 */
interface PartialRange {
  /** 首行，从零开始计数。 */ start: number
  /** 尾行的下一个位置。 */ end: number
}

/** 桌面端一次只读检查的结果，令牌和块坐标仅适用于这里返回的完整补丁。 */
export interface PartialPreview {
  /** 绑定文件版本、方向和仓库状态的原生令牌。 */ token: string
  /** 含完整对象号，不能借用普通差异的行坐标。 */ diff: GitDiff
  /** 对应各块的正文范围，header 是块头行下标。 */ hunks: (PartialRange & { header: number })[]
}

/** 前后两次命令都必须沿用同一份文件路径、方向和列表快照。 */
export interface PartialTarget {
  /** 仓库列表的写入令牌，与单文件预览令牌分别核对。 */ expected: string
  /** 工作树中的相对路径。 */ path: string
  /** staged 对应取消暂存，unstaged 对应暂存。 */ layer: 'staged' | 'unstaged'
}

/** 只传选择范围，补丁和最终索引内容始终由原生命令重新计算。 */
export interface PartialRequest extends PartialTarget {
  /** 选择开始时取得的预览令牌。 */ token: string
  /** 按补丁顺序排列、互不相交的选区。 */ ranges: PartialRange[]
}

/** 只合并相邻的增删行，跨上下文、换行标记和块头时另起范围，避免夹带未选行。 */
export function partialRanges(selected: Set<number>) {
  const ranges: PartialRange[] = []
  for (const index of [...selected].sort((a, b) => a - b)) {
    const previous = ranges[ranges.length - 1]
    if (previous?.end === index) previous.end++
    else ranges.push({ start: index, end: index + 1 })
  }
  return ranges
}

/** 隔离命令参数，禁止传入工作区原文、绝对目录或未跟踪文件。 */
function parameters(projectId: string, { expected, path, layer }: PartialTarget) {
  if (!isTauri() || previewGit) throw new Error('请在桌面应用中使用精细暂存。')
  if (!projectId || !path || !expected.trim() || !['staged', 'unstaged'].includes(layer)) {
    throw new Error('缺少有效的仓库或文件版本，请刷新后重试。')
  }
  return { projectId, expected, path, layer }
}

/** 预览和写入共用过期提示。权限、锁、过滤器等拒绝原因仍按原文展示。 */
export function partialError(error: unknown) {
  const reason = error instanceof Error ? error.message : String(error)
  if (/已变化|已过期|重新预览|stale|expired/i.test(reason)) return '精细暂存预览已过期，请刷新后重新选择。' + reason
  if (/git_partial_\w+.*not found/i.test(reason)) return '当前桌面版本尚未提供精细暂存，请升级后重试。'
  return reason || '无法核对精细暂存，请刷新后重试。'
}

/** 只在用户进入选择模式时读取完整补丁，不增加普通预览的查询成本。 */
export async function previewGitPartial(projectId: string, target: PartialTarget) {
  return invoke<PartialPreview>('git_partial_preview', parameters(projectId, target))
}

/** 暂存与丢弃共用同一套非空选区检查，只允许行边界通过 IPC，不透传额外属性。 */
export function checkedPartialRanges({ token, ranges }: Pick<PartialRequest, 'token' | 'ranges'>) {
  if (!token.trim() || !ranges.length || ranges.some(({ start, end }, i) =>
    !Number.isSafeInteger(start) || !Number.isSafeInteger(end) || start < 0 || end <= start
    || (i > 0 && start < ranges[i - 1].end))) throw new Error('选区或预览令牌无效，请重新预览。')
  return ranges.map(({ start, end }) => ({ start, end }))
}

/** 确认只发一次专用命令，拒绝时绝不改用整文件暂存。 */
export async function applyGitPartial(projectId: string, request: PartialRequest) {
  const ranges = checkedPartialRanges(request)
  try {
    await invoke<void>('git_partial_apply', {
      ...parameters(projectId, request), token: request.token, ranges,
    })
  } catch (error) {
    throw partialError(error)
  }
}
