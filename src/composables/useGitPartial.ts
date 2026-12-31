import { computed, ref, shallowRef, watch } from 'vue'
import type { GitChange, GitDiff, GitRepository } from '@/lib/git'
import { diffRows } from '@/lib/gitDiff'
import {
  checkedLines, partialControls, partialError, partialRanges, partialUnavailable, previewGitPartial,
  type PartialRequest, type PartialSelection, type PartialTarget,
} from '@/lib/gitPartial'

/** 由工作台提供当前可写的文件，刷新、切仓、失焦或同树写入时撤销。 */
interface PartialContext {
  /** 项目记录标识，路径仍由桌面端查表。 */ projectId: string
  /** 列表快照，用于识别即使令牌相同的外部刷新。 */ repo: GitRepository
  /** 当前文件和改动方向。 */ change: GitChange
  /** 原始只读预览，退出选择时继续显示。 */ diff: GitDiff
}

/** 只读核对弹窗持有的展示快照，不把待写参数暴露给模板。 */
export interface PartialReview {
  /** 用户确认的来源补丁。 */ diff: GitDiff
  /** 预览仅列已选增删行，保留原始行号和符号。 */ selection: PartialSelection
  /** 一次写入只作用于这个相对路径。 */ path: string
  /** 标识从暂存区移除选择，避免把方向误解为丢弃磁盘编辑。 */ removing: boolean
}

/** 在内存维护一份文件的临时选择。确认后仍由工作台按工作树互斥执行，不单独写入。 */
export function useGitPartial(context: () => PartialContext | null) {
  /** 任何同步失效都会推进请求序号；同一文件重开后也不能接收先前响应。 */
  let sequence = 0
  /** 保留原始请求及文件令牌，拒绝使用刷新后的列表令牌拼装旧选区。 */
  let source: (PartialTarget & { token: string }) | undefined
  /** 等待原生只读预览时允许取消，不允许重复发起。 */
  const loading = ref(false)
  /** 保留当前文件的不可用原因，独立于写入队列的结果。 */
  const error = ref('')
  /** 预览与选择分开存放，按钮切换时复用原始补丁和行映射。 */
  const diff = shallowRef<GitDiff>()
  const selection = shallowRef<PartialSelection>()
  /** 全选只覆盖通过原生块边界核验的增删行。方向键移动和逐行选择都不必重算所有坐标。 */
  const selectable = shallowRef<number[]>([])
  /** 所有入口都只允许从可选行中增删，因此可按数量判断是否已覆盖整个文件。 */
  const allSelected = computed(() => !!selection.value?.selected.size && selection.value.selected.size === selectable.value.length)
  /** 以对象身份识别本次确认，取消后再打开也不接受旧弹窗的事件。 */
  const review = shallowRef<PartialReview>()
  /** 通过缓存的计算属性固定上下文身份，任何依赖变化都触发同步撤销。 */
  const current = computed(context)
  /** 已知不可用的状态只给出原因，不请求桌面端。 */
  const unavailable = computed(() => {
    const view = current.value
    return view ? partialUnavailable(view.change, view.diff, diffRows(view.diff)) : ''
  })

  /** 清空选区、令牌和焦点，保留普通差异以及工作台提交草稿。 */
  function reset() {
    ++sequence
    source = undefined
    loading.value = false
    diff.value = undefined
    selection.value = undefined
    selectable.value = []
    review.value = undefined
    error.value = ''
  }
  const stop = watch(current, reset, { flush: 'sync' })

  /** 完整预览可能与普通补丁的头部不同，必须先按返回的块边界重新核对每个候选行。 */
  async function start() {
    const view = current.value
    if (!view || loading.value || selection.value || unavailable.value || view.change.layer === 'untracked') return
    const target: PartialTarget = { expected: view.repo.writeToken, path: view.change.path, layer: view.change.layer }
    const request = ++sequence
    loading.value = true
    error.value = ''
    try {
      const preview = await previewGitPartial(view.projectId, target)
      if (sequence !== request || current.value !== view) return
      const rows = diffRows(preview.diff)
      const reason = partialUnavailable(view.change, preview.diff, rows)
      if (reason || !rows || !preview.token?.trim()) throw new Error(reason || '预览令牌无效，请刷新后重试。')
      const controls = partialControls(rows)
      const headers = [...controls.keys()].filter(index => rows[index].kind === 'hunk')
      if (!headers.length || headers.length !== preview.hunks.length || headers.some((header, i) => {
        const hunk = preview.hunks[i]
        const lines = controls.get(header)!.lines
        return hunk.header !== header || hunk.start !== header + 1 || !lines.length
          || !Number.isSafeInteger(hunk.end) || hunk.end > (headers[i + 1] ?? rows.length)
          || lines.some(line => line < hunk.start || line >= hunk.end)
      })) throw new Error('预览块与文件差异不一致，请重新读取。')
      source = { ...target, token: preview.token }
      diff.value = preview.diff
      selectable.value = headers.flatMap(header => controls.get(header)!.lines)
      selection.value = { rows, controls, selected: new Set(), focus: headers[0] }
    } catch (cause) {
      if (request === sequence) error.value = partialError(cause)
    } finally {
      if (request === sequence) loading.value = false
    }
  }

  /** 移动焦点不会改变选择，也不会触发写入。 */
  function focus(index: number) {
    const state = selection.value
    if (!review.value && state?.controls.has(index) && state.focus !== index) selection.value = { ...state, focus: index }
  }

  /** 只接受映射表中的块头或增删行，未选中的内容永远不随邻居一起切换。 */
  function toggle(index: number) {
    const state = selection.value
    const control = state?.controls.get(index)
    if (review.value || !state || !control) return
    const selected = new Set(state.selected)
    const remove = checkedLines(control.lines, selected) === true
    for (const line of control.lines) {
      if (remove) selected.delete(line)
      else selected.add(line)
    }
    selection.value = { ...state, selected, focus: index }
  }

  /** 全选和单选走完全相同的行范围转换，不允许绕过完整预览或夹带上下文。 */
  function toggleAll() {
    const state = selection.value
    if (review.value || !state || source?.layer !== 'unstaged') return
    selection.value = { ...state, selected: new Set(allSelected.value ? [] : selectable.value) }
  }

  /** 为丢弃核对固定原始令牌与范围，取消后保留选择，不借用或消费暂存确认。 */
  function discardSelection() {
    const view = current.value
    if (!view || !source || review.value || !selection.value?.selected.size || source.layer !== 'unstaged'
      || view.change.layer !== source.layer || view.change.status !== 'M' || view.change.originalPath
      || source.expected !== view.repo.writeToken || source.path !== view.change.path) return
    return { expected: source.expected, path: source.path, token: source.token, ranges: partialRanges(selection.value.selected) }
  }

  /** 确认框打开后固定选区。取消核对仅退回编辑，退出模式才丢弃所有选择。 */
  function inspect() {
    const state = selection.value
    if (!source || !state?.selected.size || !diff.value || review.value || !current.value) return
    review.value = { diff: diff.value, path: source.path, removing: source.layer === 'staged',
      selection: { ...state, readonly: true } }
  }

  /** 在进入写队列之前一次性消费确认。即使按钮连击或旧事件迟到，也不会复用令牌。 */
  function consume(receipt: PartialReview): PartialRequest | undefined {
    if (!receipt || receipt !== review.value || !source || !selection.value || !current.value) return
    const { repo, change } = current.value
    const request = { ...source, ranges: partialRanges(selection.value.selected) }
    reset()
    if (request.expected !== repo.writeToken || request.path !== change.path || request.layer !== change.layer) {
      error.value = '精细暂存预览已过期，请刷新后重新选择。'
      return
    }
    return request
  }

  /** 销毁工作台时同时停止同步监听，已发出的原生只读请求不再交付。 */
  function dispose() {
    stop()
    reset()
  }

  return { loading, error, unavailable, diff, selection, review, start, focus, toggle, toggleAll, allSelected,
    discardSelection, inspect, consume, reset, dispose }
}
