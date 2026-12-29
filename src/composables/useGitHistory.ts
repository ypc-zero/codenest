import { computed, ref, shallowRef } from 'vue'
import { createCommitGraph, type CommitGraphRow } from '@/lib/commitGraph'
import type { GitDiff } from '@/lib/git'
import {
  loadCommitDetail, loadCommitDiff, loadHistoryPage, loadHistoryRefs,
  type CommitDetail, type HistoryCommit, type HistoryFile, type HistoryRef, type HistoryRefs,
} from '@/lib/gitHistory'

/** 每个分页固定读取的提交数，首屏无需等待整仓历史。 */
const pageSize = 60

/** 同一行的提交与连线在一页返回后同时追加，共用渲染和滚动位置。 */
interface HistoryRow {
  /** 不受分支移动影响的提交内容。 */ commit: HistoryCommit
  /** 该行上、下边界的连线和当前节点。 */ graph: CommitGraphRow
}

/** 根据同一次引用快照固定分页起点。标签用于标注，远端跟踪分支按开关加入。 */
function revisionTips(snapshot: HistoryRefs, scope: string, remotes: boolean): string[] {
  if (scope === 'current') return snapshot.head ? [snapshot.head] : []
  if (scope !== 'all') {
    const branch = snapshot.refs.find(item => item.name === scope)
    return branch ? [branch.oid] : []
  }
  const tips = new Set<string>()
  if (snapshot.head) tips.add(snapshot.head)
  for (const item of snapshot.refs) {
    if (item.kind === 'local' || (remotes && item.kind === 'remote')) tips.add(item.oid)
  }
  // 后端将完整对象标识放在 BTreeSet 中排序。只变更 HEAD 的指向时不应丢弃已加载的全部分支历史。
  return [...tips].sort()
}

/** 单个历史页的状态。列表、父提交比较和文件查询各自校验请求序号。 */
export function useGitHistory() {
  let projectId = ''
  /** 引用同步独立于翻页与筛选，允许用户在读取引用期间继续查看当前图。 */
  let refsVersion = 0
  let listVersion = 0
  let detailVersion = 0
  let diffVersion = 0
  let graph = createCommitGraph()
  let tips: string[] = []
  /** 引用只在进入或刷新时读取，之后可以在本地切换筛选条件。 */
  const snapshot = shallowRef<HistoryRefs | null>(null)
  const scope = ref('current')
  const remotes = ref(false)
  const rows = shallowRef<HistoryRow[]>([])
  const lanes = ref(1)
  const hasMore = ref(false)
  const loading = ref(false)
  const listError = ref('')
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

  /** 对标签建索引，分页和虚拟列表滚动均不需要反复遍历整个引用表。 */
  const labels = computed(() => {
    const indexed = new Map<string, HistoryRef[]>()
    for (const item of snapshot.value?.refs ?? []) {
      if (item.kind === 'remote' && !remotes.value) continue
      let group = indexed.get(item.oid)
      if (!group) indexed.set(item.oid, group = [])
      group.push(item)
    }
    return indexed
  })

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

  /** 新的筛选或引用快照重新建立图形上下文，不能接上旧图的轨道。 */
  function clearList() {
    ++listVersion
    graph = createCommitGraph()
    rows.value = []
    lanes.value = 1
    tips = []
    listError.value = ''
    hasMore.value = false
    clearCommit()
    return listVersion
  }

  /** 从已固定的起点继续分页。加载失败保留先前行、图和选中项，允许重试同一页。 */
  async function readPage(version: number) {
    loading.value = true
    listError.value = ''
    try {
      const page = await loadHistoryPage(projectId, tips, rows.value.length, pageSize)
      if (version !== listVersion) return
      const layout = graph.append(page.commits)
      const batch = page.commits.map((commit, index) => ({ commit, graph: layout[index] }))
      for (const row of layout) lanes.value = Math.max(lanes.value, row.laneCount)
      rows.value = rows.value.concat(batch)
      hasMore.value = page.hasMore
    } catch (error) {
      if (version === listVersion) listError.value = String(error)
    } finally {
      if (version === listVersion) loading.value = false
    }
  }

  /** 被删除的分支或被隐藏的远端筛选回到 HEAD，避免保留空的筛选值。 */
  function currentTips(refs: HistoryRefs) {
    if (scope.value !== 'current' && scope.value !== 'all' && !refs.refs.some(item =>
      item.name === scope.value && (item.kind === 'local' || (remotes.value && item.kind === 'remote')),
    )) scope.value = 'current'
    return revisionTips(refs, scope.value, remotes.value)
  }

  /** 以当前筛选重建图，首屏仍包含原提交时恢复对应父提交。 */
  async function firstPage(version: number, previous: HistoryCommit | null, previousParent: string | null) {
    if (!snapshot.value) return
    tips = currentTips(snapshot.value)
    if (!tips.length) {
      loading.value = false
      return
    }
    await readPage(version)
    if (version !== listVersion || !previous || selected.value) return
    const match = rows.value.find(row => row.commit.oid === previous.oid)
    if (match) void selectCommit(match.commit, previousParent)
  }

  /** 读取仓库当前引用；刷新期间分支即使发生移动也不会混入旧分页。 */
  async function open(id: string) {
    ++refsVersion
    const same = id === projectId
    const previous = same ? selected.value : null
    const previousParent = parent.value
    const version = clearList()
    if (!same) {
      scope.value = 'current'
      remotes.value = false
    }
    projectId = id
    snapshot.value = null
    loading.value = true
    try {
      const refs = await loadHistoryRefs(id)
      if (version !== listVersion) return
      snapshot.value = refs
      await firstPage(version, previous, previousParent)
    } catch (error) {
      if (version === listVersion) {
        listError.value = String(error)
        loading.value = false
      }
    }
  }

  /** 回到已打开的工作树时只读引用。起点不变就复用全部页面、比较结果与滚动位置。 */
  async function synchronize() {
    if (!snapshot.value) return open(projectId)
    const request = ++refsVersion
    let refs: HistoryRefs
    try {
      refs = await loadHistoryRefs(projectId)
    } catch (error) {
      if (request !== refsVersion) return
      clearList()
      snapshot.value = null
      loading.value = false
      listError.value = String(error)
      return
    }
    if (request !== refsVersion) return
    // 读取期间用户可能修改了筛选，必须根据最新筛选计算遍历起点。
    snapshot.value = refs
    const next = currentTips(refs)
    if (next.length === tips.length && next.every((oid, i) => oid === tips[i]) && !listError.value) return
    const previous = selected.value
    const previousParent = parent.value
    await firstPage(clearList(), previous, previousParent)
  }

  /** 仅更改可见提交，筛选不会变更 Git 的分支引用和工作树。 */
  async function filter(nextScope: string, showRemotes: boolean) {
    const previous = selected.value
    const previousParent = parent.value
    scope.value = nextScope
    remotes.value = showRemotes
    const version = clearList()
    await firstPage(version, previous, previousParent)
  }

  /** 追加按钮只允许一次分页请求，追加不重读正在查看的提交。 */
  async function more() {
    if (hasMore.value && !loading.value) await readPage(listVersion)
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
      const value = await loadCommitDetail(projectId, commit.oid, base)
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
    if (file.value?.path === change.path && (diffLoading.value || diff.value)) return
    const version = ++diffVersion
    file.value = change
    diff.value = null
    diffError.value = ''
    diffLoading.value = true
    try {
      const result = await loadCommitDiff(projectId, current.oid, current.parent, change)
      if (version === diffVersion) diff.value = result
    } catch (error) {
      if (version === diffVersion) diffError.value = String(error)
    } finally {
      if (version === diffVersion) diffLoading.value = false
    }
  }

  /** 离开组件后作废所有在途工作，防止再触发一次下游查询。 */
  function dispose() { ++refsVersion; ++listVersion; ++detailVersion; ++diffVersion }

  return {
    snapshot, scope, remotes, labels, rows, lanes, hasMore, loading, listError,
    selected, parent, detail, detailLoading, detailError, file, diff, diffLoading, diffError,
    open, synchronize, filter, more, selectCommit, selectFile, dispose,
  }
}
