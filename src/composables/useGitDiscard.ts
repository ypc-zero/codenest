import { computed, ref, shallowRef, watch } from 'vue'
import type { GitChange, GitRepository } from '@/lib/git'
import { reviewGitDiscard, type DiscardBackup, type DiscardRequest, type DiscardReview } from '@/lib/gitDiscard'
import { discardHistory, discardHistoryKey } from '@/lib/gitDiscardHistory'
import type { useGitPartial } from './useGitPartial'

/** 还原可以从干净工作树发起，只有丢弃要求当前文件的完整选区。 */
interface DiscardContext {
  /** 只使用工作台已打开的项目。 */ projectId: string
  /** 手动刷新即使结果相同，也要撤销上一份确认。 */ repo: GitRepository
  /** 切换文件或改动层使在途的预览失效。 */ change: GitChange | null
}

/** 只管理丢弃与还原的只读核对；实际写入仍由工作台的同树互斥队列负责。 */
export function useGitDiscard(context: () => DiscardContext | null, partial: ReturnType<typeof useGitPartial>) {
  /** 通过对象身份绑定请求，防止取消后同路径重开收到迟到的结果。 */
  let pending: DiscardRequest | undefined
  /** 工作树、仓库版本、前台状态或写锁变化时撤销旧请求。 */
  const current = computed(context)
  /** 每次读回工作树后重新加载，包含工作区已干净、重启后尚未选择文件的场景。 */
  const backups = computed(() => {
    const view = current.value
    return view ? discardHistory(discardHistoryKey(view.projectId, view.repo.root)) : []
  })
  /** 正在读取时允许取消，正式确认前没有磁盘写入。 */
  const loading = ref(false)
  /** 与写入结果分开，预览拒绝时保留原备份位置。 */
  const error = ref('')
  /** 保留原生回执的对象身份，关闭后禁止复用旧票据。 */
  const review = shallowRef<DiscardReview>()

  /** 取消核对不会清理原选区，也不会移除任何备份记录。 */
  function cancel() {
    pending = undefined
    loading.value = false
    review.value = undefined
    error.value = ''
  }
  // 只有选区内容变化才撤销，方向键或鼠标焦点变化不影响已核对的范围。
  const stop = watch([current, () => partial.selection.value?.selected, partial.loading, partial.review], cancel, { flush: 'sync' })

  /** 从精细暂存选区或当前列表中的一条备份发起，两个方向不能混用。 */
  async function inspect(original?: DiscardBackup) {
    const view = current.value
    if (!view || pending || partial.review.value || partial.loading.value) return
    let request: DiscardRequest
    if (original) {
      if (partial.selection.value || !backups.value.includes(original)) return
      request = { expected: view.repo.writeToken, path: original.path, restoreKey: original.key, token: '', ranges: [] }
    } else {
      const selection = partial.discardSelection()
      if (!selection || view.change?.path !== selection.path || selection.expected !== view.repo.writeToken) return
      request = { ...selection, restoreKey: null }
    }
    pending = request
    loading.value = true
    error.value = ''
    try {
      const result = await reviewGitDiscard(view.projectId, request, view.repo.root, original)
      if (pending !== request) return
      if (current.value !== view || view.repo.writeToken !== request.expected) return cancel()
      review.value = result
    } catch (cause) {
      if (pending !== request) return
      pending = undefined
      const reason = cause instanceof Error ? cause.message : String(cause)
      error.value = (reason || '无法核对文件，请刷新后重试。') + (original ? ' 明文备份位置：' + original.backup : '')
    } finally {
      if (!pending || pending === request) loading.value = false
    }
  }

  /** 在入队前同步消费当前回执。过期或重复事件不能取得任何写入参数。 */
  function consume(receipt: DiscardReview) {
    const view = current.value
    const request = pending
    if (!view || !request || receipt !== review.value || loading.value) return
    cancel()
    if (view.repo.writeToken !== request.expected || receipt.root !== view.repo.root || receipt.path !== request.path) return
    return request
  }

  /** 销毁后不再接收之前的原生预览。 */
  function dispose() {
    stop()
    cancel()
  }

  return { backups, loading, error, review, inspect, cancel, consume, dispose }
}
