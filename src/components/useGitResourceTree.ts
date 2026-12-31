import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { useGitBranches } from '@/composables/useGitBranches'
import type { GitRepository } from '@/lib/git'
import { loadGitTags, type GitTag } from '@/lib/gitTags'
import { loadStashes, type StashEntry } from '@/lib/gitStash'
import { loadWorktrees, type WorktreeEntry } from '@/lib/gitWorktrees'
import { loadGitRemoteBranches, resourcePreferences as preferences, saveResourcePreferences,
  type BranchRequest, type LocalBranch, type RemoteBranch } from '@/lib/gitBranches'

/** 资源栏的工作台上下文，只有父级负责执行实际写入。 */
export interface ResourceProps {
  /** 项目标识。 */ projectId: string
  /** 当前工作树快照。 */ repo: GitRepository
  /** 同令牌刷新也递增的版本。 */ revision: number
  /** 工作台刷新或写入中。 */ busy: boolean
  /** 历史正在浏览的完整引用。 */ browsing: string
  /** 窄窗覆盖模式。 */ overlay: boolean
  /** 沿用工作台的本机远端清单，不重复请求或向侧栏传递真实地址。 */ remotes?: readonly string[]
  /** 上游状态正在重新读取，旧清单不可用于发起操作。 */ remoteLoading?: boolean
  /** 上游查询失败时不能显示为无远端。 */ remoteFailure?: string
  /** 已确认操作的统一入口。 */ switchBranch: (request: BranchRequest) => Promise<void>
}

/** 行对象直接保留原列表项，避免按短名重新解析写入目标。 */
export type Branch = LocalBranch | RemoteBranch

/** 组合输入保留给输入法，只有菜单打开时拦截外层的 Esc。 */
export function handleResourceKey(event: KeyboardEvent, panel: boolean, dismiss: () => void) {
  if (event.isComposing || event.keyCode === 229) {
    event.stopPropagation()
    return true
  }
  if (event.key !== 'Escape' || !panel) return false
  event.stopPropagation()
  event.preventDefault()
  dismiss()
  return true
}

/** 将鼠标的第一次点击暂存到双击窗口结束，键盘与菜单操作即时生效。 */
export function resourceClicks(show: (key: string) => void) {
  let pending: ReturnType<typeof setTimeout> | undefined
  /** 第二次按下、切换仓库或销毁组件时取消未执行的浏览。 */
  function clearPending() {
    clearTimeout(pending)
    pending = undefined
  }
  /** detail 为零代表键盘或辅助技术激活。 */
  function browse(key: string, event?: MouseEvent) {
    clearPending()
    if (!event?.detail) show(key)
    else if (event.detail === 1) pending = setTimeout(() => show(key), 500)
  }
  return { browse, clearPending }
}

/** 收藏、历史与菜单均使用完整引用作为标识。 */
export function fullRef(item: Branch) {
  return ('tracking' in item ? 'refs/remotes/' : 'refs/heads/') + item.name
}

/** 扁平可见行。目录仅保留展开状态，叶子保留分支快照。 */
interface Row {
  /** 目录或分支唯一键。 */ key: string
  /** 相对父目录的名称。 */ label: string
  /** 缩进层级。 */ depth: number
  /** 目录展开状态。 */ open?: boolean
  /** 仅分支行提供。 */ item?: Branch
}

/** 复用顶栏的本地快照、名称检查和确认，远端只补充明确的关联信息。 */
export function useGitResourceTree(props: ResourceProps) {
  /** 搜索不写入折叠偏好，也不缩小重名检查的范围。 */
  const search = ref('')
  const keyword = computed(() => search.value.trim().toLowerCase())
  const prefs = ref(preferences(props.repo.root))
  /** 远端列表为空代表已读取，无值代表尚未请求或正在读取。 */
  const remote = shallowRef<RemoteBranch[]>()
  const remoteError = ref('')
  const reading = ref(false)
  /** 菜单与确认持有同一个引用，直到取消或完成提交。 */
  const selected = shallowRef<Branch>()
  const failure = ref('')
  /** 切仓、重试和卸载都使在途回调失效。 */
  let epoch = 0
  const local = useGitBranches({
    get projectId() { return props.projectId },
    get repository() { return props.repo },
    get disabled() { return props.busy },
    active: true,
    /** 复用本地确认生成的请求，保持本地与远端的提交号独立。 */
    async switchBranch(request) {
      const item = selected.value
      if (item && 'tracking' in item) {
        request = { ...request, remoteRef: fullRef(item), remoteOid: item.oid }
      }
      const version = epoch
      selected.value = undefined
      try {
        await props.switchBranch(request)
        return true
      } catch (error) {
        if (version === epoch) failure.value = String(error)
        return false
      } finally {
        // 顶栏确认会消费并关闭快照，常驻侧栏在取消写入等未刷新场景也要恢复。
        if (version === epoch && !props.busy) refresh()
      }
    },
  })

  /** 搜索时临时展开所有命中的父级，清空后恢复。 */
  function expanded(key: string, fallback = true): boolean {
    return !!keyword.value || (prefs.value.groups.get(key) ?? fallback)
  }

  /** 收藏与展开状态只在用户主动操作时写回。 */
  function toggle(key: string, open?: boolean) {
    const { stars, groups } = prefs.value
    if (open !== undefined) groups.set(key, !open)
    else if (!stars.delete(key)) stars.add(key)
    saveResourcePreferences(prefs.value)
  }

  /** 仅在展开、搜索或需要恢复远端收藏时读取本地跟踪引用。 */
  const needRemote = computed(() => expanded('remote', false) ||
    (expanded('stars') && [...prefs.value.stars].some(key => key.startsWith('refs/remotes/'))))
  /** 同一快照合并并发读取，失败后可显式重试。 */
  async function readRemote() {
    if (props.busy || reading.value || remote.value || !needRemote.value) return
    const version = epoch
    reading.value = true
    remoteError.value = ''
    try {
      const result = await loadGitRemoteBranches(props.projectId, props.repo.writeToken)
      if (epoch === version) remote.value = result
    } catch (error) {
      if (epoch === version) remoteError.value = String(error) || '读取远程分支失败'
    } finally {
      if (epoch === version) reading.value = false
    }
  }

  /** 撤销确认，保留列表及搜索。 */
  function dismiss() {
    selected.value = undefined
    local.back()
  }

  /** 新工作台快照不能沿用旧菜单、旧目标或远端读取结果。 */
  function refresh() {
    epoch++
    dismiss()
    local.close()
    remote.value = undefined
    remoteError.value = ''
    reading.value = false
    if (!props.busy) {
      void local.load()
      void readRemote()
    }
  }
  // 管理命令在成功后迁移收藏，读回仓库时同步展示新名称。
  watch(() => props.repo, () => { prefs.value = preferences(props.repo.root) })
  watch([() => props.projectId, () => props.repo.root], () => {
    prefs.value = preferences(props.repo.root)
    search.value = ''
    failure.value = ''
  }, { flush: 'sync' })
  watch([() => props.projectId, () => props.repo.root, () => props.repo, () => props.repo.writeToken,
    () => props.revision, () => props.busy], refresh, { immediate: true })
  watch(needRemote, () => void readRemote())
  onScopeDispose(() => { epoch++; local.close() })

  /** 只接受本地快照中名称与提交号均一致的跟踪分支，沿用顶栏占用检查。 */
  const tracking = computed(() => {
    const item = selected.value
    if (!item || !('tracking' in item)) return []
    const targets = new Map(local.filtered.value.map(branch => [branch.name, branch]))
    return item.tracking.map(branch => {
      const target = targets.get(branch.name)
      return { branch, target: target?.oid === branch.oid && branch.worktreePath === target.worktreePath ? target : undefined }
    })
  })

  /** 远端只有一个可用跟踪目标时直接进入确认，多个目标时由用户选择。 */
  function activate(item: Branch) {
    selected.value = item
    if (!('tracking' in item)) local.choose(item)
    else if (!item.tracking.length) create(item)
    else if (tracking.value.length === 1 && tracking.value[0].target) local.choose(tracking.value[0].target)
  }

  /** 新分支默认名仅供编辑，不自动选择同名本地分支。 */
  function create(item?: RemoteBranch) {
    selected.value = item
    local.choose('create')
    if (local.choice.value === 'create') local.newName.value = item?.branch ?? search.value
  }

  /** 按首次出现顺序输出路径，当前分支由顶栏逻辑置顶。折叠时跳过整段后代。 */
  function rows(items: Branch[], flat: boolean) {
    const result: Row[] = []
    // 当前分支置顶后，同目录条目可能不连续。先归入父目录，再按目录顺序展开。
    const children = new Map<string, Row[]>()
    for (const item of items) {
      const parts = flat ? [item.name] : 'tracking' in item
        ? [item.remote, ...item.branch.split('/')] : item.name.split('/')
      const label = parts.pop()!
      let key = 'tracking' in item ? 'remote' : 'local'
      let visible = true
      let siblings = result
      for (const [depth, part] of parts.entries()) {
        key += '/' + encodeURIComponent(part)
        const open = expanded(key, key.startsWith('local/') &&
          props.repo.headState === 'branch' && props.repo.branch.startsWith(parts.slice(0, depth + 1).join('/') + '/'))
        if (!children.has(key)) {
          children.set(key, [])
          siblings.push({ key, depth, label: part, open })
        }
        if (!open) { visible = false; break }
        siblings = children.get(key)!
      }
      if (visible) siblings.push({ key: fullRef(item), depth: parts.length, label, item })
    }
    const ordered: Row[] = []
    const stack = result.reverse()
    while (stack.length) {
      const row = stack.pop()!
      ordered.push(row)
      const nested = children.get(row.key)
      if (nested) for (let i = nested.length - 1; i >= 0; i--) stack.push(nested[i])
    }
    return ordered
  }

  /** 未读分组不显示零计数，失效收藏不回退到其他同名引用。 */
  const sections = computed(() => {
    const match = (item: Branch) => fullRef(item).toLowerCase().includes(keyword.value)
    const locals = local.filtered.value.filter(match)
    const remotes = remote.value?.filter(match)
    const favorites = [...locals, ...remotes ?? []].filter(item => prefs.value.stars.has(fullRef(item)))
    return [
      { key: 'stars', label: '收藏', items: favorites },
      { key: 'local', label: '本地分支', items: local.loading.value || local.error.value || props.busy ? undefined : locals },
      { key: 'remote', label: '远程分支', items: remotes },
    // 仅收藏远端且折叠时仍保留组标题，否则重启后没有重新展开的入口。
    ].filter(section => section.key !== 'stars' || favorites.length ||
      (!keyword.value && !remote.value && [...prefs.value.stars].some(key => key.startsWith('refs/remotes/')))).map(section => {
      const open = expanded(section.key, section.key !== 'remote')
      return { ...section, open, rows: open ? rows(section.items ?? [], section.key === 'stars') : [] }
    })
  })

  /** 标签、搁置和工作树共用懒加载与失效策略。搜索只临时展开，输入时不反复查询 Git。 */
  function lazyRows<T>(key: string, load: (id: string, expected: string) => Promise<T[]>, failureText: string) {
    const open = computed(() => expanded(key, false))
    const data = shallowRef<T[]>()
    const error = ref('')
    const retry = ref(0)
    watch([open, () => props.projectId, () => props.repo, () => props.repo.writeToken,
      () => props.busy, () => props.revision, retry], async (_, __, onCleanup) => {
      data.value = undefined
      error.value = ''
      if (props.busy || !open.value) return
      let stale = false
      onCleanup(() => { stale = true })
      try {
        const result = await load(props.projectId, props.repo.writeToken)
        if (!stale) data.value = result
      } catch {
        if (!stale) error.value = failureText
      }
    }, { immediate: true })
    return { open, data, error, retry }
  }

  const { open: tagsOpen, data: tags, error: tagError, retry: retryTags } =
    lazyRows<GitTag>('tags', loadGitTags, '读取标签失败，请刷新后重试。')
  const configsOpen = computed(() => expanded('configs', false))
  /** 保留原始标签对象，过滤只影响可见性，不参与构造删除目标。 */
  const tagRows = computed(() => tags.value?.filter(item => item.name.toLowerCase().includes(keyword.value)))
  const configRows = computed(() => (props.remotes ?? []).filter(name => name.toLowerCase().includes(keyword.value)))

  /** 仅在展开或搜索时读取本地搁置，折叠与切仓后丢弃在途结果。 */
  const { open: stashOpen, data: stashes, error: stashError, retry: retryStash } =
    lazyRows<StashEntry>('stash', loadStashes, '搁置列表读取失败，请刷新后重试。')
  const stashRows = computed(() => stashes.value?.filter(item =>
    ('stash@{' + item.index + '} ' + item.subject + ' ' + item.oid).toLowerCase().includes(keyword.value)))

  /** 搜索不扫描每棵树的文件。锁定原因也可帮助定位外接盘与临时工作。 */
  const { open: treesOpen, data: trees, error: treeError, retry: retryTrees } =
    lazyRows<WorktreeEntry>('worktrees', loadWorktrees, '工作树读取失败，请刷新后重试。')
  const treeRows = computed(() => trees.value?.filter(item =>
    [item.path, item.branch, item.oid, item.reason].join(' ').toLowerCase().includes(keyword.value)))

  return { treesOpen, treeRows, treeError, retryTrees,
    stashOpen, stashRows, stashError, retryStash, tagsOpen, tagRows, tagError, retryTags, configsOpen, configRows,
    local, search, keyword, prefs, sections, toggle, selected, tracking, dismiss, activate, create,
    reading, remoteError, readRemote, refresh, failure }
}
