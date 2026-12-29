import { ref, shallowRef } from 'vue'
import type { GitDiff } from '@/lib/git'
import { loadCommitDetail, loadCommitDiff, type CommitDetail, type HistoryCommit, type HistoryFile } from '@/lib/gitHistory'

/** 历史页和上游预览分别持有各自的选择，复用父提交切换、补丁读取和过期响应处理。 */
export function useGitCommitDetail(projectId: () => string) {
  /** 详情请求与补丁请求独立递增，选择提交会同时失效两类请求。 */
  let detailVersion = 0
  let diffVersion = 0
  /** 点击提交后建立独立详情；只有点选其中的文件才读取补丁。 */
  const selected = shallowRef<HistoryCommit | null>(null)
  const parent = ref<string | null>(null)
  const detail = shallowRef<CommitDetail | null>(null)
  const detailLoading = ref(false)
  const detailError = ref('')
  const file = shallowRef<HistoryFile | null>(null)
  const diff = shallowRef<GitDiff | null>(null)
  const diffLoading = ref(false)
  const diffError = ref('')

  /** 切换父提交或仓库时清除先前文件的内容并作废在途响应。 */
  function clearFile() {
    ++diffVersion
    file.value = null
    diff.value = null
    diffError.value = ''
    diffLoading.value = false
  }

  /** 清空上一个节点的详情、父提交和文件选择。 */
  function clearCommit() {
    ++detailVersion
    selected.value = null
    parent.value = null
    detail.value = null
    detailLoading.value = false
    detailError.value = ''
    clearFile()
  }

  /** 按真实父提交读取文件清单；根提交用空父标识与空树比较。 */
  async function selectCommit(commit: HistoryCommit, comparison?: string | null) {
    const current = selected.value?.oid === commit.oid
    const base = comparison === undefined ? (current ? parent.value : commit.parents[0] ?? null) : comparison
    // 连点当前节点保留已打开的文件。失败后的重试和刷新后的首次读取仍会执行。
    if (current && parent.value === base && (detailLoading.value || detail.value)) return
    const version = ++detailVersion
    clearFile()
    selected.value = commit
    parent.value = base
    detail.value = null
    detailError.value = ''
    detailLoading.value = true
    try {
      const value = await loadCommitDetail(projectId(), commit.oid, base)
      if (version !== detailVersion) return
      detail.value = value
      parent.value = value.parent
    } catch (error) {
      if (version === detailVersion) detailError.value = String(error)
    } finally {
      if (version === detailVersion) detailLoading.value = false
    }
  }

  /** 文件与确定的提交、父提交一起提交查询，迟到的补丁不会覆盖新的选择。 */
  async function selectFile(change: HistoryFile) {
    const current = detail.value
    if (!current) return
    await readPatch(change, () => loadCommitDiff(projectId(), current.oid, current.parent, change))
  }

  /** 逐文件补丁读取共用序号。上游整批比较提供自己的读取函数，切换到单次提交会作废旧补丁。 */
  async function readPatch(change: HistoryFile, load: () => Promise<GitDiff>) {
    if (file.value?.path === change.path && (diffLoading.value || diff.value)) return
    const version = ++diffVersion
    file.value = change
    diff.value = null
    diffError.value = ''
    diffLoading.value = true
    try {
      const result = await load()
      if (version === diffVersion) diff.value = result
    } catch (error) {
      if (version === diffVersion) diffError.value = String(error)
    } finally {
      if (version === diffVersion) diffLoading.value = false
    }
  }

  return {
    selected, parent, detail, detailLoading, detailError, file, diff, diffLoading, diffError,
    clearCommit, clearFile, selectCommit, selectFile, readPatch,
  }
}
