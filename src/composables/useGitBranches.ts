import { computed, ref, watch } from 'vue'
import { previewGit, type GitRepository } from '@/lib/git'
import { loadGitLocalBranches, type BranchRequest, type LocalBranch, type LocalBranches } from '@/lib/gitBranches'

/** 分支菜单受当前工作台控制。工作台承担写入串行化、结果提示和仓库刷新。 */
export interface BranchMenuProps {
  /** 当前已保存的项目标识，实际路径由桌面端解析。 */ projectId: string
  /** 工作台当前展示的状态，列表与写入必须沿用同一份快照。 */ repository: GitRepository
  /** 仅前台标签接受操作，离开标签时同时关闭浮层。 */ active: boolean
  /** 工作台正在更新或写入时，不允许继续操作旧列表。 */ disabled: boolean
  /** 用户明确确认后交给工作台执行，返回是否接受或完成此次写入。 */ switchBranch: (request: BranchRequest) => Promise<boolean>
}

/** Git 的特殊引用会在操作期间出现或消失。与桌面端 RESERVED_REFS 保持一致，避免同名时误解用户意图。 */
const reservedRefs = new Set([
  'HEAD', 'ORIG_HEAD', 'FETCH_HEAD', 'MERGE_HEAD', 'REBASE_HEAD', 'REVERT_HEAD', 'CHERRY_PICK_HEAD',
  'BISECT_HEAD', 'AUTO_MERGE',
])

/** 即时指出常见的 Git 引用名错误。保留原文，最终合法性和磁盘冲突仍由桌面端核验。 */
export function branchNameError(name: string, branches: LocalBranch[] = []) {
  if (!name) return '请输入新分支名称。'
  if (name.trim() !== name) return '请移除分支名首尾的空白字符。'
  if (reservedRefs.has(name.toUpperCase()) || name === '@' || name === '(detached)') return '这是 Git 保留名称，请换一个分支名。'
  if (/^refs\//i.test(name)) return '请输入本地分支短名，例如 feature/menu。'
  if (/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(name)) return '分支名与完整的 Git 对象标识难以区分，请换一个名称。'
  if (name.startsWith('-')) return '分支名不能以短横线开头。'
  if (/[\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/u.test(name)) return '分支名不能包含零宽字符或方向控制符。'
  if (/[\x00-\x20\x7f~^:?*\[\\]/.test(name)) return '分支名不能包含空格、控制字符或 ~ ^ : ? * [ \\。'
  if (name.includes('..') || name.includes('@{') || name.endsWith('.')) return '分支名不能包含 .. 或 @{，也不能以点结尾。'
  if (name.split('/').some(part => !part || part.startsWith('.') || part.endsWith('.lock'))) {
    return '用斜杠分隔的名称段不能为空、以点开头或以 .lock 结尾。'
  }
  // Windows 版与桌面端一起拒绝仅大小写不同的同名分支。实际交给 Git 的名称不做转换。
  const folded = name.toLowerCase()
  if (branches.some(branch => branch.name.toLowerCase() === folded)) return '该本地分支已存在，请返回列表选择或换一个名称。'
  if (branches.some(branch => branch.name.startsWith(name + '/') || name.startsWith(branch.name + '/'))) {
    return '该名称与已有本地分支的路径冲突，请换一个名称。'
  }
  return ''
}

/** 维护一次菜单会话的查询、筛选和二次确认，独立于历史页的分支筛选。 */
export function useGitBranches(props: BranchMenuProps) {
  /** 每次打开、重读或关闭都使上一次列表请求失效，包含同仓同令牌的重新打开。 */
  let revision = 0
  /** 保存读取时的令牌，确认时不能从更新后的仓库补取令牌。 */
  const snapshot = ref<(LocalBranches & { expected: string }) | null>(null)
  /** 只有当前工作台可接受交互，外部开始写入后立即收起菜单。 */
  const enabled = computed(() => props.active && !props.disabled)
  /** 只在顶栏主动打开时挂载面板，后台标签不保留浮层。 */
  const visible = ref(false)
  /** 仅最后一次查询可以结束加载状态。 */
  const loading = ref(false)
  /** 最近一次有效读取失败的原因，重试时立即清空。 */
  const error = ref('')
  /** 筛选词在返回列表时保留，关闭面板后清空。 */
  const query = ref('')
  /** 新分支草稿独立于筛选词，返回列表就撤销。 */
  const newName = ref('')
  /** 空值显示列表，create 表示从当前提交新建，行对象保留切换时看到的完整目标。 */
  const choice = ref<'create' | LocalBranch | null>(null)
  /** 分离 HEAD 下的短标识即使恰巧与某个分支同名，也不代表当前已检出该分支。 */
  const headLabel = computed(() => {
    const repo = props.repository
    if (repo.headState === 'detached') return '分离 HEAD · ' + repo.branch
    if (repo.headState === 'unborn') return repo.branch + ' · 尚无提交'
    return repo.branch
  })
  /** 置顶当前分支，避免分支较多时被分页隐藏。筛选不改变真实分支名称和原始列表。 */
  const filtered = computed(() => {
    const keyword = query.value.trim().toLowerCase()
    const matches = snapshot.value?.branches.filter(branch => branch.name.toLowerCase().includes(keyword)) ?? []
    const current = matches.findIndex(isCurrent)
    if (current > 0) matches.unshift(...matches.splice(current, 1))
    return matches
  })
  /** 桌面端的具体原因优先；仓库明确无提交或有冲突时也不能开放确认按钮。 */
  const blockedReason = computed(() => {
    if (snapshot.value?.blockedReason) return snapshot.value.blockedReason
    if (props.repository.headState === 'unborn') return '请先创建首次提交，再新建或切换分支。'
    if (props.repository.changes.some(item => item.status === 'U')) return '请先解决文件冲突，再新建或切换分支。'
    return ''
  })
  /** 同一路径可以分别有已暂存和未暂存内容，因此分层计数，不累加为文件总数。 */
  const summary = computed(() => {
    const counts = { staged: 0, unstaged: 0, untracked: 0 }
    for (const change of props.repository.changes) counts[change.layer]++
    return props.repository.changes.length
      ? '已暂存 ' + counts.staged + ' · 未暂存 ' + counts.unstaged + ' · 未跟踪 ' + counts.untracked
      : '工作区干净'
  })

  /** 检出状态只按实际 HEAD 判断，不能用工作树路径的字符串比较推断。 */
  function isCurrent(branch: LocalBranch) {
    return props.repository.headState === 'branch' && props.repository.branch === branch.name
  }

  /** 返回列表或重读时撤销上一次确认，不保留待写入的分支名。 */
  function back() {
    choice.value = null
    newName.value = ''
  }

  /** 关闭后清空快照，确保迟到的桌面查询结果不会恢复面板。 */
  function close() {
    ++revision
    visible.value = false
    snapshot.value = null
    loading.value = false
    error.value = ''
    query.value = ''
    back()
  }

  /** 打开与失败重试共用同一个入口，旧请求不能覆盖新列表、提示或加载状态。 */
  async function load() {
    if (!enabled.value) return
    const request = ++revision
    const expected = props.repository.writeToken
    visible.value = true
    snapshot.value = null
    loading.value = true
    error.value = ''
    back()
    try {
      const result = await loadGitLocalBranches(props.projectId, expected)
      if (revision === request) snapshot.value = { ...result, expected }
    } catch (cause) {
      if (revision === request) error.value = (cause instanceof Error ? cause.message : String(cause)) || '读取本地分支失败。'
    } finally {
      if (revision === request) loading.value = false
    }
  }

  /** 拒绝来自已关闭面板、旧列表、当前分支或已被其他工作树占用的选择。 */
  function available(target: 'create' | LocalBranch) {
    const list = snapshot.value
    if (!visible.value || !enabled.value || !list || blockedReason.value || list.expected !== props.repository.writeToken) return false
    return target === 'create' || (list.branches.includes(target) && !isCurrent(target) && target.worktreePath === null)
  }

  /** 选择只打开确认页。输入筛选词后可沿用原文作为新分支名称，仍需显式确认。 */
  function choose(target: 'create' | LocalBranch) {
    if (!available(target)) return
    choice.value = target
    if (target === 'create') newName.value = query.value
  }

  /** 用完整列表检查名称，不能因为筛选隐藏了某行而放过重名。 */
  const invalidName = computed(() => choice.value === 'create' ? branchNameError(newName.value, snapshot.value?.branches ?? []) : '')
  /** 只读预览允许查看确认页，但任何路径都不能提交写入。 */
  const canConfirm = computed(() => !previewGit && !!choice.value && available(choice.value) && !invalidName.value)

  /** 确认时只转交当次选择，立即收起面板，不等待工作台写入和刷新，避免重复提交。 */
  function confirm() {
    const target = choice.value
    const list = snapshot.value
    if (!canConfirm.value || !target || !list) return
    const request: BranchRequest = {
      expected: list.expected,
      name: target === 'create' ? newName.value : target.name,
      create: target === 'create',
      targetOid: target === 'create' ? null : target.oid,
    }
    try {
      return props.switchBranch(request)
    } finally {
      close()
    }
  }

  // 仓库刷新、原地更新令牌、切换项目或停用后台标签时，旧确认和在途读取一并作废。
  watch([() => props.projectId, () => props.repository, () => props.repository.writeToken, enabled], close, { flush: 'sync' })

  return {
    visible, enabled, loading, error, query, filtered, headLabel, summary, blockedReason,
    choice, newName, invalidName, canConfirm, isCurrent, load, close, choose, back, confirm,
  }
}
