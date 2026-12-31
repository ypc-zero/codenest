import { computed, reactive, ref, shallowRef, watch } from 'vue'
import { useGitPartial, type PartialReview } from './useGitPartial'
import { applyGitPartial } from '@/lib/gitPartial'
import { useGitDiscard } from './useGitDiscard'
import { applyGitDiscard, type DiscardReview } from '@/lib/gitDiscard'
import { discardHistoryKey, recordDiscard } from '@/lib/gitDiscardHistory'
import {
  commitGitStaged, loadGitConflictDetail, loadGitDiff, loadGitRepository, setGitStaged,
  type GitChange, type GitConflictDetail, type GitDiff, type GitRepository,
} from '@/lib/git'
import { switchGitBranch, manageGitBranch, type ManageBranchRequest, type BranchRequest } from '@/lib/gitBranches'
import { changeGitTag, type TagRequest } from '@/lib/gitTags'
import { writeStash, type StashRequest } from '@/lib/gitStash'
import { directoryPrefix, writeWorktree, type WorktreeRequest } from '@/lib/gitWorktrees'
import { fetchGitRemote, type FetchRequest } from '@/lib/gitRemote'
import { fastForwardGit, type AdvanceRequest } from '@/lib/gitAdvance'
import { applyGitMerge, startGitMerge, type MergeRequest } from '@/lib/gitMerge'
import {
  applyGitConflict, reviewGitConflict, supportsConflictWrite,
  type ConflictRequest, type ConflictReview, type GitConflictChoice,
} from '@/lib/gitConflictWrite'
import { publishGitBranch, pushGitCurrent, type PublishRequest, type PushRequest } from '@/lib/gitPush'
import { linkGitUpstream, type LinkRequest } from '@/lib/gitLinkUpstream'
import { addGitRemote, type AddRemoteRequest } from '@/lib/gitAddRemote'
import { summarizeGitTab, type GitTabStatus } from '@/lib/gitTabs'
import {
  initializeGit, inspectGitDirectory, saveGitIdentity, type GitDirectory, type GitIdentity,
  type IdentityRequest, type InitRequest,
} from '@/lib/gitSetup'

/** 应用会话内按项目及其当前路径保存提交草稿，避免切换仓库或修正路径后串用说明。 */
const drafts = reactive(new Map<string, string>())
/** 离开工作台不会取消已提交的原生写入；重新进入同一项目时等待它结束后再读状态。 */
const pendingWrites = new Map<string, Promise<void | string | null>>()
/** 根目录与其子项目共用一份索引。这里按 Git 给出的工作树根路径协调界面，后端仍需独立复核。 */
const writingRoots = reactive(new Set<string>())
/** 只记录最后一次完成的写入，不保留组件实例。不同工作树可能共享分支引用。 */
const finishedWrite = shallowRef<{ owner: symbol; root: string; kind: WriteKind; refsChanged: boolean }>()
/** 写入完成时已离开项目的错误或恢复提示，交给下一次进入相同项目和路径的工作台显示一次。 */
const unreadWriteFeedback = new Map<string, WriteFeedback>()
/** 每次原生查询发出时分配跨标签序号，避免旧读回改写同一工作树的新标签摘要。 */
let querySequence = 0

/** 获取、推送、首次发布可能更新跟踪引用，快进还会更新工作树。所有操作共享同一工作树的写入锁。 */
type WriteKind = 'stage' | 'unstage' | 'discard' | 'commit' | 'branch' | 'tag' | 'stash' | 'worktree' | 'initialize' | 'identity' | 'fetch' | 'conflict' | keyof typeof previewLabels

/** 每次预览写入都带有独立的结果文案，切换项目后仍提示用户回到原仓库核对。 */
const previewLabels = { advance: '快进', merge: '合并', push: '推送', publish: '发布', link: '关联上游', addRemote: '添加远端' } as const

/** 新提交的标识只能从原生成功回执读取，因此允许在写入完成后再生成反馈。 */
type SuccessMessage = string | (() => string)
/** 合并报错或回执带警告时不能从前端判定工作树和索引是否一致。 */
const verifyMerge = '请先保全当前编辑，核对分支历史、工作树和暂存区，不要直接重试或提交。'

/** 工作台写入结果。推送已成功但跟踪未同步时显示警告，避免将其误解为需要重试的失败。 */
interface WriteFeedback {
  /** 直接呈现的中文结果，拒绝时保留原生命令的完整原因。 */ text: string
  /** 失败或现有本地操作需要人工恢复时使用错误提示。 */ error: boolean
  /** 推送已经成功、仍需核对跟踪信息时使用单独的警告色。 */ warning?: boolean
}

/** 一个工作台实例的查询状态。仓库和差异分别计数，避免迟到的结果或错误覆盖新选择。 */
export function useGitWorkbench(isVisible?: () => boolean, publish?: (status: GitTabStatus | null) => void) {
  /** 排除本标签发出的同步通知，自己的写入还要恢复文件的改动层。 */
  const owner = Symbol('Git 工作台')
  /** 当前项目标识仅用于调用桌面查询；路径交由后端从项目记录解析。 */
  let projectId = ''
  /** 仅切换项目、修正路径或离开视图会使当前写入的界面归属失效。 */
  let contextVersion = 0
  const contextKey = ref('')
  /** 每次刷新或离开仓库时使之前的状态请求失效。 */
  let repositoryRequest = 0
  /** 已有状态查询时，短时间内多个激活事件只要求在它之后再核对一次。 */
  let readAgain = false
  /** 同一轮查询的调用者共享完成通知，便于在最后一个结果可见后恢复操作。 */
  let reading: Promise<void> | undefined
  /** 选择其他文件、刷新或切仓时使之前的文件查询失效。 */
  let diffRequest = 0
  /** 仓库状态和当前改动。只有用户点选条目后才请求该文件的差异。 */
  const repository = ref<GitRepository | null>(null)
  /** 仓库查询失败后补充的只读诊断，初始化入口只接受 plain 状态。 */
  const directory = ref<GitDirectory | null>(null)
  const selected = ref<GitChange | null>(null)
  const diff = ref<GitDiff | null>(null)
  /** 所有阶段随一次查询返回，只在当前选择有效时保留，不与普通文件补丁共用内容。 */
  const conflict = shallowRef<GitConflictDetail | null>(null)
  /** 仅保留当前详情的一次请求。取消、重读或改选后即使参数相同也不接受旧响应。 */
  let conflictRequest: ConflictRequest | null = null
  /** 正在向桌面核对差异，尚未发出任何写入。 */
  const reviewingConflict = ref(false)
  /** 浅引用保留回执身份，避免关闭后重开的同路径弹窗误用旧确认。 */
  const conflictReview = shallowRef<ConflictReview | null>(null)
  /** 状态与差异分别保留加载和失败状态，读取文件失败时仍可选择其他文件。 */
  const repositoryLoading = ref(false)
  const repositoryError = ref('')
  const diffLoading = ref(false)
  const diffError = ref('')
  /** 写入与读回期间禁用重复提交；失败提示与读回状态分别显示。 */
  const writing = ref<WriteKind | null>(null)
  /** 别的项目正在修改同一工作树时，不使用旧内容发起新的写入。 */
  const peerWriting = computed(() => !writing.value && writingRoots.has(repository.value?.root ?? directory.value?.path ?? ''))
  const feedback = ref<WriteFeedback | null>(null)
  /** 提交后或写入被拒后，已访问的历史页应丢弃旧引用快照。 */
  const historyRevision = ref(0)
  /** 一个文件同时存在两层改动时，只统计确实展示在已暂存分组里的那一项。 */
  const stagedCount = computed(() => repository.value?.changes.filter(change => change.layer === 'staged').length ?? 0)
  const conflicted = computed(() => repository.value?.changes.some(change => change.status === 'U') ?? false)
  /** 精细选择与原始预览共存。后台重读一开始即失效，即便缓存暂存补丁或读回相同令牌也不恢复。 */
  const fineStage = useGitPartial(() => {
    const repo = repository.value
    const change = selected.value
    if (!repo?.writeToken || !change || !diff.value || !repo.changes.includes(change)
      || repo.mergeState || conflicted.value || repositoryLoading.value || diffLoading.value
      || writing.value || peerWriting.value || (isVisible && !isVisible())) return null
    return { projectId, repo, change, diff: diff.value }
  })
  /** 还原仅依赖当前仓库，不要求文件仍在列表。操作中、冲突和其他标签写入期间一律撤销。 */
  const discard = useGitDiscard(() => {
    const repo = repository.value
    if (!repo?.writeToken || !repo.root || repo.mergeState || repo.stashConflict || conflicted.value
      || repositoryLoading.value || writing.value || peerWriting.value || (isVisible && !isVisible())) return null
    return { projectId, repo, change: selected.value }
  }, fineStage)
  /** 输入只更新当前项目的草稿，本地提交成功后才删除所提交的那份文本。 */
  const message = computed({
    get: () => drafts.get(contextKey.value) ?? '',
    set: (value: string) => {
      if (value) drafts.set(contextKey.value, value)
      else drafts.delete(contextKey.value)
    },
  })

  /** 普通差异和冲突详情共用请求编号。等待读回时可保留列表选择，但不保留旧内容或错误。 */
  function resetPreview(loading = false) {
    discard.cancel()
    cancelConflictReview()
    diff.value = null
    conflict.value = null
    diffLoading.value = loading
    diffError.value = ''
    return ++diffRequest
  }

  /** 撤下已失效的仓库和补丁，避免读取失败后还能对着旧状态操作。 */
  function clearRepository() {
    resetPreview()
    repository.value = null
    selected.value = null
  }

  /** 窗口焦点、标签激活与写入完成可能连续到达。串行核对最新状态，避免同时启动多批 Git 子进程。 */
  function reload(previous: GitChange | null, followPath = false, background = false) {
    if (background && repositoryLoading.value && reading) {
      readAgain = true
      return reading
    }
    reading = readRepository(previous, followPath, background)
    return reading
  }

  /** 后台核对时保留输入焦点和列表，只有实际执行文件操作才允许跟随改动层。 */
  async function readRepository(previous: GitChange | null, followPath: boolean, background: boolean) {
    const request = ++repositoryRequest
    /** 手动刷新同一项目时，子目录可能已在外部成为独立仓库。 */
    const previousRoot = repository.value?.root
    let refreshHistory = background
    if (!background) clearRepository()
    // 在外部解决冲突后，工作区内容可能已变，即使状态令牌相同也不能保留旧阶段或接受在途结果。
    else if (selected.value?.status === 'U' || diffLoading.value) resetPreview(true)
    repositoryError.value = ''
    repositoryLoading.value = true
    try {
      const key = contextKey.value
      const pending = pendingWrites.get(key)
      if (pending) {
        try { await pending } catch { /* 已执行的写入可能失败，仍需读取磁盘现状。 */ }
        if (request !== repositoryRequest) return
        refreshHistory = true
      }
      const unread = unreadWriteFeedback.get(key)
      if (unread !== undefined) {
        feedback.value = unread
        unreadWriteFeedback.delete(key)
      }
      let result: GitRepository
      let sequence: number
      for (;;) {
        // 若刚等完写入，接下来这次读取已经覆盖此时之前的通知，无需再重读一次。
        readAgain = false
        try {
          sequence = ++querySequence
          result = await loadGitRepository(projectId)
          if (request !== repositoryRequest) return
          if (!readAgain) break
        } catch (error) {
          // 写入期间短暂失败且已收到新通知时，使用最新读回结果。不同项目仍由请求编号隔离。
          if (request !== repositoryRequest) return
          if (!readAgain) {
            // 只补充目录分类，诊断本身失败时保留最早的状态错误，不将其误判为普通目录。
            const detail = await inspectGitDirectory(projectId).catch(() => null)
            if (request !== repositoryRequest) return
            if (!readAgain) {
              directory.value = detail?.kind === 'repository' ? null : detail
              throw error
            }
          }
        }
        refreshHistory = true
      }
      // 后台等待期间用户可能另选了文件。始终以最后一次选择为准，并作废旧补丁。
      const selection = background ? (repository.value?.root === result.root ? selected.value : null) : previous
      // 暂存补丁与 HEAD、索引和路径绑定。工作区文本可在状态相同的情况下变化，仍需重读。
      const cachedPatch = background && selection?.layer === 'staged' && result.writeToken
        && result.writeToken === repository.value?.writeToken && diff.value?.kind === 'patch' ? diff.value : null
      if (background) {
        if (!writing.value && !feedback.value?.error && !feedback.value?.warning && repository.value?.writeToken !== result.writeToken) feedback.value = null
        clearRepository()
      }
      directory.value = null
      repository.value = result
      publish?.(summarizeGitTab(result, sequence))
      if (selection) {
        const current = result.changes.find(item => item.path === selection.path && item.layer === selection.layer)
          ?? (followPath ? result.changes.find(item => item.path === selection.path) : undefined)
        // 同一路径已恢复为普通修改时收起冲突详情，避免对已解决路径自动请求另一种补丁。
        if (selection.status === 'U' && (current?.status !== 'U' || result.root !== previousRoot)) return
        if (current && cachedPatch && current.originalPath === selection.originalPath && current.status === selection.status) {
          selected.value = current
          diff.value = cachedPatch
        } else if (current) void readPreview(current)
      }
    } catch (error) {
      if (request === repositoryRequest) {
        clearRepository()
        repositoryError.value = String(error)
        publish?.(null)
      }
    } finally {
      if (request === repositoryRequest) {
        repositoryLoading.value = false
        if (refreshHistory) historyRevision.value++
      }
    }
  }

  /** 继续与中止复用合并的工作树锁、跨标签通知及失败读回。成功文案取自原生端。 */
  async function finishMerge(repo: GitRepository, abort: boolean, run: () => Promise<string>) {
    if (repo !== repository.value || (isVisible && !isVisible()) || !repo.writeToken
      || !['conflicted', 'pendingCommit'].includes(repo.mergeState?.phase ?? '')) return false
    let receipt = ''
    aborting.value = abort
    try {
      return await write('merge', async () => { receipt = await run() }, () => receipt)
    } finally {
      aborting.value = false
    }
  }
  /** 中止期间单独显示进度，避免误报正在创建提交。 */
  const aborting = ref(false)

  /** 打开或刷新仓库。切换上下文后，旧项目的异步结果、错误和提交说明不会覆盖新项目。 */
  async function open(id: string, path = '') {
    const key = JSON.stringify([id, path])
    const same = key === contextKey.value
    if (!same) {
      contextVersion++
      projectId = id
      contextKey.value = key
      writing.value = null
      directory.value = null
    }
    feedback.value = null
    await reload(same ? selected.value : null)
  }

  /** 仅在前台核对。原生命令执行中由写入者负责读回，读回期间其他标签可能已完成下一次写入。 */
  async function synchronize() {
    if (!projectId || peerWriting.value || (isVisible && !isVisible())) return
    // 原生命令返回后已释放工作树锁，当前标签仍处于写入反馈阶段。此时不能吞掉后续激活或写入通知。
    if (writing.value && !repositoryLoading.value) return
    await reload(selected.value, false, true)
  }

  /** 标签在总览和其他项目背后保持挂载，恢复可见后再支付查询成本。 */
  const stopVisibility = isVisible && watch(isVisible, visible => {
    if (visible) void synchronize()
    else if (selected.value?.status === 'U') resetPreview()
  })
  /** 写入结束后通知前台。除普通合并涉及的同树标签外，后台项目留待激活时更新。 */
  const stopUpdates = isVisible && watch(finishedWrite, event => {
    if (!event || event.owner === owner || !projectId) return
    // 合并可能留下待核对的备份，同树后台标签也要及时更新摘要和只读状态。
    if (!isVisible()) {
      if (event.kind === 'merge' && repository.value?.root === event.root) void reload(selected.value, false, true)
      return
    }
    // 父目录刚初始化时，已打开的子项目还没有仓库根。重新查询真实归属，不直接复用父标签的快照。
    const newlyCovered = event.kind === 'initialize' && directory.value?.path
      && directoryPrefix(directory.value.path).startsWith(directoryPrefix(event.root))
    if (newlyCovered || repository.value?.root === event.root || (!repository.value && repositoryLoading.value)) {
      void synchronize()
    } else if (event.refsChanged) {
      // 关联工作树不共享索引和 HEAD，但已打开的历史需要检查新增或移动的引用。
      historyRevision.value++
    }
  }, { flush: 'sync' })

  /** 在当前状态生成的版本上执行一次写入，随后重读磁盘。失败时同样刷新，便于核对外部变化再重试。 */
  async function write(kind: WriteKind, run: () => Promise<void | string | null>, success: SuccessMessage, change?: GitChange) {
    const key = contextKey.value
    const root = kind === 'initialize' ? directory.value?.path : repository.value?.root
    if (!root || repositoryLoading.value || writing.value || peerWriting.value || pendingWrites.has(key)) return false
    writingRoots.add(root)
    const version = contextVersion
    const submitted = message.value
    writing.value = kind
    feedback.value = null
    const pending = Promise.resolve().then(run)
    pendingWrites.set(key, pending)
    let attention = false
    /** 这些操作即使已生效也可能需要人工核对跟踪状态，不能将后续警告标成失败。 */
    const updatesTracking = kind === 'push' || kind === 'publish' || kind === 'link' || kind === 'addRemote'
    let completedWithWarning = false
    let result = ''
    try {
      const warning = await pending
      result = typeof success === 'function' ? success() : success
      // 钩子和提交已经完成时，恢复索引的后续提示必须保留，但已提交的说明仍需清空。
      if (warning) {
        attention = true
        completedWithWarning = updatesTracking || kind === 'merge' || kind === 'tag' || kind === 'stash' || kind === 'worktree' || kind === 'discard'
        // 首次发布的原生警告已说明成功，原样呈现即可，避免让用户误以为发生了第二次推送。
        result = kind === 'merge' ? result + warning + ' ' + verifyMerge
          : kind === 'push' ? '推送成功，请核对跟踪状态。' + warning : warning
      }
      if (kind === 'commit' && drafts.get(key) === submitted) drafts.delete(key)
    } catch (error) {
      attention = true
      result = (kind === 'merge' || (updatesTracking && kind !== 'push')) && error instanceof Error ? error.message : String(error)
      if (kind === 'merge') result += ' ' + verifyMerge
    } finally {
      pendingWrites.delete(key)
      writingRoots.delete(root)
    }
    /** 先保存提示及其状态，再通知可能已重新打开的同一项目，不能把跟踪警告改成失败。 */
    const outcome: WriteFeedback = completedWithWarning ? { text: result, error: false, warning: true } : { text: result, error: attention }
    if (version !== contextVersion && (attention || kind === 'merge' || kind === 'conflict' || kind === 'discard')) unreadWriteFeedback.set(key, outcome)
    /** 远端引用或跟踪配置变化后读回本机状态。保持所选文件、改动层和提交草稿。 */
    const trackingOnly = kind === 'fetch' || kind === 'tag' || kind === 'stash' || kind === 'worktree' || updatesTracking
    const refsChanged = kind === 'branch' || kind === 'commit' || kind === 'initialize' || trackingOnly
      || kind === 'advance' || kind === 'merge' || attention
    finishedWrite.value = { owner, root, kind, refsChanged }
    if (version !== contextVersion) return false
    feedback.value = outcome
    // 获取和推送均保留当前文件与改动层，后台读回结束时统一刷新跟踪状态和历史一次。
    if (refsChanged && !trackingOnly) historyRevision.value++
    // 身份保存自带配置读回，成功时无需丢弃暂存区和当前补丁。初始化无论成败都重新识别目录。
    if (kind !== 'identity' || attention) {
      await reload(selected.value, !attention && !!change && selected.value?.path === change.path, trackingOnly)
    }
    if (version === contextVersion) writing.value = null
    return version === contextVersion && !attention
  }

  /** 确认时仍须是同一普通目录，已有文件不会因用户在另一窗口创建它而被前端覆盖。 */
  async function initialize(request: InitRequest) {
    const current = directory.value
    if ((isVisible && !isVisible()) || current?.kind !== 'plain' || repository.value || !request.expected
      || request.expected !== current.token || (current.hasIgnore && request.template !== null)) return false
    const id = projectId
    return write('initialize', () => initializeGit(id, request), '仓库已初始化，文件尚未暂存。')
  }

  /** 复用工作树互斥与错误恢复机制，只有当前标签仍对应同一工作树时才交付保存结果。 */
  async function saveIdentity(root: string, request: IdentityRequest): Promise<GitIdentity> {
    if ((isVisible && !isVisible()) || root !== repository.value?.root || !request.expected) {
      throw new Error('仓库已变化，请重新读取提交身份。')
    }
    const id = projectId
    const version = contextVersion
    let saved: GitIdentity | undefined
    await write('identity', async () => {
      saved = await saveGitIdentity(id, request)
      return saved.warning
    }, '已保存此仓库的提交身份。')
    if (version !== contextVersion || repository.value?.root !== root) throw new Error('工作树已变化，请重新读取提交身份。')
    if (!saved) throw new Error(feedback.value?.error ? feedback.value.text : '工作树正在更新，请稍后重试。')
    return saved
  }

  /** 只有前台明确确认的操作才可以联网。获取结果与提交草稿互不影响，失败不自动重试。 */
  async function fetchRemote(request: FetchRequest) {
    if ((isVisible && !isVisible()) || !request.token || !request.remote || !request.operationId
      || !request.expected || request.expected !== repository.value?.writeToken) {
      throw new Error('仓库或远端已变化，请重新核对。')
    }
    const id = projectId
    const version = contextVersion
    if (repositoryLoading.value || writing.value || peerWriting.value || pendingWrites.has(contextKey.value)) {
      throw new Error('工作树正在更新，请稍后重试。')
    }
    const done = await write('fetch', () => fetchGitRemote(id, request),
      '已从 ' + request.remote + ' 获取远端引用，当前分支和文件保持不变。')
    if (version !== contextVersion) throw new Error('工作树已变化，请在原项目核对获取结果。')
    if (!done) throw new Error(feedback.value?.text || '未完成获取，请刷新后核对。')
  }

  /** 预览写入共用互斥和项目归属核对。只在本次确认内使用令牌，成功附带的警告留在工作台。 */
  async function applyPreview(kind: keyof typeof previewLabels, request: Pick<AdvanceRequest, 'expected' | 'token'>,
    run: (id: string) => Promise<string | null>, success: SuccessMessage) {
    /** 远端属于仓库，未提交和分离 HEAD 也能添加。其他预览操作必须仍处于普通分支。 */
    const repo = repository.value
    if ((isVisible && !isVisible()) || !repo || (kind !== 'addRemote' && repo.headState !== 'branch') || !request.expected
      || request.expected !== repo.writeToken || !request.token?.trim()) {
      if (kind === 'addRemote') throw new Error('工作树已变化，请刷新后重新预览。')
      throw new Error('当前分支或上游已变化，请重新预览。')
    }
    /** 项目标识与本次操作一起固定，异步写入不能指向后来选中的仓库。 */
    const id = projectId
    /** 同一项目调整路径时也要停止向原视图交付结果。 */
    const version = contextVersion
    if (repositoryLoading.value || writing.value || peerWriting.value || pendingWrites.has(contextKey.value)) {
      throw new Error('工作树正在更新，请稍后重试。')
    }
    /** 写入已经生效时，即使随后读回出现警告也应退出确认，不能自动重试。 */
    let completed = false
    await write(kind, async () => {
      /** 只有命令正常返回才视为成功，拒绝时原样保留远端结果不明等提示。 */
      const warning = await run(id)
      completed = true
      return warning
    }, success)
    /** 文案只取决于提交时确定的操作，不引用其他项目的状态。 */
    const label = previewLabels[kind]
    if (version !== contextVersion) throw new Error('项目已变化，请在原项目核对' + label + '结果。')
    if (!completed) throw new Error(feedback.value?.text || label + '未完成，请刷新后重新预览。')
  }

  /** 快进的目标摘要仅用于反馈，实际目标仍由桌面端从预览令牌核实。 */
  async function fastForward(request: AdvanceRequest) {
    if (!request.target) throw new Error('当前分支或上游已变化，请重新预览。')
    await applyPreview('advance', request, id => fastForwardGit(id, request),
      '已将“' + repository.value?.branch + '”快进到 ' + request.target.slice(0, 8) + '。')
  }

  /** 本地合并沿用快进的互斥和读回。新提交由桌面端创建，不使用或清空普通提交草稿。 */
  async function applyMerge(request: MergeRequest) {
    /** 即使状态标记改变时写入版本没有变化，也不能在已有操作上继续合并。 */
    const repo = repository.value
    if (repo?.mergeState || repo?.changes.length || request.comparison.initial) {
      throw new Error('工作树存在改动或操作状态已变化，请先核对。')
    }
    if (request.start) {
      /** 启动真实合并不会生成提交，完成后直接读取实际合并标记。 */
      let notice = ''
      await applyPreview('merge', request, async id => {
        notice = await startGitMerge(id, request)
        return null
      }, () => notice)
      return
    }
    /** 预览里没有新提交的标识，仅在成功回执到达后填入。 */
    let commit = ''
    await applyPreview('merge', request, async id => {
      const receipt = await applyGitMerge(id, request)
      commit = receipt.commit
      return receipt.warning
    }, () => '已创建本地合并提交 ' + commit + '，未推送。')
  }

  /** 撤回核对请求及其票据，禁止迟到响应重新打开弹窗。 */
  function cancelConflictReview() {
    conflictRequest = null
    reviewingConflict.value = false
    conflictReview.value = null
  }

  /** 详情版本失效时卸载试选，沿用文件读取失败的刷新入口，不能在旧块上重试。 */
  function invalidateConflict(detail: GitConflictDetail, reason: string) {
    if (conflict.value !== detail) return
    resetPreview()
    diffError.value = reason + ' 请刷新仓库后重新读取冲突文件。'
  }

  /** 必须仍在原未合并文件和普通合并现场。任何读回或同树写入期间均不接受确认。 */
  function conflictReady(detail: GitConflictDetail) {
    return (!isVisible || isVisible()) && !repositoryLoading.value && !diffLoading.value && !writing.value
      && !peerWriting.value && !pendingWrites.has(contextKey.value) && repository.value?.mergeState?.phase === 'conflicted'
      && selected.value?.status === 'U' && selected.value.path === detail.path && conflict.value === detail
      && supportsConflictWrite(detail)
  }

  /** 全文复核通过后只接收选项副本。无试选快照时才允许显式传 null 检查原件。 */
  async function reviewConflict(detail: GitConflictDetail, choices: GitConflictChoice[] | null) {
    /** 固定本次列表和试选快照，不从迟到响应补齐请求。 */
    const repo = repository.value
    if (conflictRequest || !repo?.writeToken || !conflictReady(detail)) return
    if (choices === null ? !!detail.draft : !detail.draft?.token || !choices.length
      || choices.length !== detail.draft.blocks.length
      || choices.some((value, i) => value === 'base' && detail.draft!.blocks[i].base === null)) return
    /** 还原不能携带旧选择，写回不能以仓库列表版本替代原文令牌。 */
    const request: ConflictRequest = {
      path: detail.path, expected: repo.writeToken, draftToken: detail.draft?.token ?? null, choices: choices ? [...choices] : [],
    }
    conflictRequest = request
    reviewingConflict.value = true
    try {
      /** 票据只在被核对的详情仍然可见时交给确认弹窗。 */
      const review = await reviewGitConflict(projectId, request, repo.root)
      if (request !== conflictRequest) return
      if (!conflictReady(detail) || repo !== repository.value || repo.writeToken !== request.expected) return cancelConflictReview()
      conflictReview.value = review
    } catch (cause) {
      if (request === conflictRequest) invalidateConflict(detail, cause instanceof Error ? cause.message : String(cause))
    } finally {
      if (request === conflictRequest) reviewingConflict.value = false
    }
  }

  /** 同步消费票据和旧试选，再借助工作台的写锁、跨标签通知和成功或失败后的读回。 */
  async function confirmConflict(review: ConflictReview) {
    /** 本次确认只能消费当前展示的回执，不接受旧弹窗或重复点击。 */
    const request = conflictRequest
    if (!request || review !== conflictReview.value) return false
    cancelConflictReview()
    /** 详情随路径或仓库变化同步失效，额外检查列表令牌和目标目录。 */
    const detail = conflict.value
    if (!detail || !conflictReady(detail) || review.root !== repository.value?.root
      || request.expected !== repository.value.writeToken || detail.path !== request.path
      || (detail.draft?.token ?? null) !== request.draftToken) return false
    /** 确认后立即撤下选择；即使工作区仍为 UU、列表令牌未变也必须重读。 */
    const revision = resetPreview(true)
    /** 固定提交时的项目，写入只回传票据和原请求。 */
    const id = projectId
    /** 路径由实际回执给出，供切回项目后查找原件。 */
    let backup = ''
    return write('conflict', async () => {
      if (revision !== diffRequest || (isVisible && !isVisible())) throw new Error('已切换文件或项目，请重新核对。')
      /** 回执方向异常时不能宣称成功，也不能自动重试。 */
      const receipt = await applyGitConflict(id, request, review.ticket)
      if (receipt.restore !== review.restore || !receipt.backup) throw new Error('写入结果不明，请刷新并核对文件和备份。')
      backup = receipt.backup
    }, () => (review.restore ? '已还原写回前原件' : '已写回试选结果') + '「' + request.path
      + '」。文件仍未合并，未自动暂存。请刷新核对。明文备份位置：' + backup)
  }

  /** 只推送当前分支。跟踪状态需要核对时明确说明推送已成功，拒绝时保留原生命令的完整提示。 */
  async function pushCurrent(request: PushRequest) {
    if (!request.operationId) throw new Error('缺少本次推送标识，请重新预览。')
    await applyPreview('push', request, id => pushGitCurrent(id, request),
      '已将“' + repository.value?.branch + '”推送到跟踪的远端分支。')
  }

  /** 只允许发布用户已预览的同名分支。命令结束后沿用推送的本机读回，保留草稿和选中的改动层。 */
  async function publishBranch(request: PublishRequest) {
    if (!request.operationId) throw new Error('缺少本次发布标识，请重新预览。')
    if (!request.remote?.trim() || request.remote === '.') throw new Error('发布远端无效，请重新选择。')
    await applyPreview('publish', request, id => publishGitBranch(id, request),
      '已发布当前分支并设置上游为“' + request.remote + '/' + repository.value?.branch + '”。')
  }

  /** 只给当前分支设置本机已有的上游，保留两端的原始名称，不接收地址或执行网络传输。 */
  async function linkUpstream(request: LinkRequest) {
    if (!request.remote?.trim() || request.remote === '.' || !request.remoteBranch?.trim()) {
      throw new Error('请选择远端和已有的跟踪分支。')
    }
    await applyPreview('link', request, id => linkGitUpstream(id, request),
      '已将“' + repository.value?.branch + '”关联到“' + request.remote + '/' + request.remoteBranch + '”，未同步提交。')
  }

  /** 地址仅交给远端命令，不能出现在工作台反馈、草稿、项目列表或后续自动获取中。 */
  async function addRemote(request: AddRemoteRequest) {
    if (!request.remote?.trim() || !request.address?.trim()) throw new Error('请填写远端名称和仓库地址。')
    await applyPreview('addRemote', request, id => addGitRemote(id, request),
      (request.edit ? '已更新远端地址“' : '已添加远端“') + request.remote + '”。需要更新跟踪分支时，请单独获取。')
  }

  /** 工作树操作会改变分支占用及公共引用，读回时保留原工作台的文件选择和草稿。 */
  async function manageWorktree(request: WorktreeRequest) {
    const repo = repository.value
    if ((isVisible && !isVisible()) || !repo || repo.mergeState || !request.expected || request.expected !== repo.writeToken) return false
    const id = projectId
    const results = {
      add: '已创建关联工作树，当前检出保持不变。',
      lock: '工作树已锁定，仍可正常编辑文件。',
      unlock: '工作树已解锁。',
      remove: '已移除关联工作树目录，保留本地分支和项目记录。',
    }
    return write('worktree', () => writeWorktree(id, request), results[request.action])
  }

  /** 搁置保留提交草稿；应用冲突后只允许本进程已核对的单文件确认。 */
  async function manageStash(request: StashRequest) {
    const repo = repository.value
    if ((isVisible && !isVisible()) || !repo || !request.expected || request.expected !== repo.writeToken) return false
    if (request.action === 'resolve' ? !repo.stashConflict : !!repo.mergeState) return false
    if ((request.action === 'apply' || request.action === 'pop') && repo.changes.length) return false
    const id = projectId
    const results = {
      save: '已保存所选改动，可在 Git 资源的搁置列表中查看。',
      apply: '已应用搁置，原记录仍保留。',
      pop: '已应用搁置并删除该记录。',
      drop: '已删除该条搁置记录。',
      resolve: '已暂存处理结果，原搁置仍保留。',
    }
    return write('stash', () => writeStash(id, request), results[request.action])
  }

  /** 复用统一仓库写入与读回，保留当前文件、索引及未提交草稿。 */
  async function changeTag(request: TagRequest) {
    const repo = repository.value
    if ((isVisible && !isVisible()) || !repo || repo.mergeState || request.expected !== repo.writeToken) return false
    const id = projectId
    const label = request.action === 'create' ? '已创建本地标签' : '已删除本地标签'
    return write('tag', () => changeGitTag(id, request), label + '“' + request.name + '”。')
  }

  /** 分支操作沿用列表读取时的令牌和用户确认的目标，不能用刷新后的状态替换这两项。 */
  async function switchBranch(request: BranchRequest): Promise<boolean> {
    if ((isVisible && !isVisible()) || request.expected !== repository.value?.writeToken) return false
    const id = projectId
    const result = request.create ? '已新建并切换到分支' : '已切换到分支'
    return write('branch', () => switchGitBranch(id, request), result + '“' + request.name + '”。')
  }

  /** 改名与安全删除共用检出操作的互斥、结果提示及关联标签刷新，不消费提交草稿。 */
  async function manageBranch(request: ManageBranchRequest) {
    const repo = repository.value
    if ((isVisible && !isVisible()) || !repo || !request.expected || request.expected !== repo.writeToken
      || repo.mergeState || repo.changes.length || repo.headState !== 'branch' || repo.branch === request.name) return false
    const id = projectId
    const result = request.action === 'rename'
      ? '已将本地分支“' + request.name + '”改名为“' + request.newName + '”。'
      : '已删除本地分支“' + request.name + '”，未修改远端。'
    return write('branch', () => manageGitBranch(id, repo.root, request), result)
  }

  /** 两种暂存共用方向、写入互斥与读回。只有传入整文件模式时才允许执行整文件命令。 */
  async function stageChange(change: GitChange, mode: 'file' | PartialReview) {
    const repo = repository.value
    if (!repo || change.status === 'U' || !repo.changes.includes(change)) return
    const id = projectId
    const removing = change.layer === 'staged'
    if (mode !== 'file') {
      const request = fineStage.consume(mode)
      if (!request) return false
      return write(removing ? 'unstage' : 'stage', () => applyGitPartial(id, request),
        (removing ? '已取消暂存' : '已暂存') + '所选 ' + mode.selection.selected.size + ' 行：' + change.path, change)
    }
    await write(removing ? 'unstage' : 'stage', () => setGitStaged(id, change, repo.writeToken),
      removing ? `已取消暂存：${change.path}` : `已暂存：${change.path}`, change)
  }

  /** 保持文件列表、右键菜单及详情栏原有调用签名，重命名仍保留原始路径。 */
  function toggleStaged(change: GitChange) {
    return stageChange(change, 'file')
  }

  /** 仅接受当前确认弹窗。旧事件、重复确认或已撤销的预览不会转成整文件操作。 */
  function confirmPartial(review: PartialReview) {
    if (!selected.value || review !== fineStage.review.value) return false
    return stageChange(selected.value, review)
  }

  /** 只执行用户确认的单文件覆盖。先固定项目和工作树，避免切仓后把异步回执记到新仓库。 */
  async function confirmDiscard(review: DiscardReview) {
    const request = discard.consume(review)
    if (!request) return false
    const id = projectId
    const revision = diffRequest
    const history = discardHistoryKey(id, review.root)
    const location = ' 明文备份位置：' + review.backup
    const success = (review.restore ? '已还原丢弃前的文件' : '已丢弃所选未暂存改动')
      + '「' + request.path + '」。暂存区保持不变。' + location
    return write('discard', async () => {
      if (revision !== diffRequest || id !== projectId || repository.value?.root !== review.root
        || repository.value.writeToken !== request.expected || (isVisible && !isVisible())) {
        throw new Error('项目或文件已变化，请重新核对。')
      }
      try {
        const receipt = await applyGitDiscard(id, request, review)
        // 后端已写入，记录失败只能提示手动保留路径，不能以失败为由再次执行。
        if (!recordDiscard(history, { path: request.path, key: receipt.key, backup: receipt.backup }, receipt.restore)) {
          return success + ' 本机无法保存还原记录的变化，请记下备份路径，重启后列表可能不完整或已过期。'
        }
      } catch (cause) {
        const reason = cause instanceof Error ? cause.message : String(cause)
        throw reason + (review.restore ? location : ' 请核对文件和预览中的备份位置：' + review.backup)
      }
    }, success)
  }

  /** 提交必须同时绑定用户看到的暂存区与身份，缺任一版本都不向桌面端发送命令。 */
  async function commit(identityExpected: string) {
    const repo = repository.value
    const text = message.value
    if (!repo || !identityExpected || !text.trim() || !stagedCount.value || conflicted.value) return
    const id = projectId
    await write('commit', () => commitGitStaged(id, repo.writeToken, text, identityExpected), '已创建本地提交。')
  }

  /** 等待后台仓库读回时仅记录最后一次点选，由队列末次结果重新匹配路径和层。 */
  async function select(change: GitChange) {
    if (writing.value === 'conflict' || writing.value === 'discard' || !repository.value?.changes.includes(change)) return
    // 已选中的冲突已有完整详情或正在请求，再次按回车只需回到版本切换器。
    if (change.status === 'U' && (diffLoading.value || conflict.value)
      && selected.value?.status === 'U' && selected.value.path === change.path) return
    if (repositoryLoading.value) {
      selected.value = change
      resetPreview(true)
      return
    }
    return readPreview(change)
  }

  /** 一次选择只发一种请求。冲突的组合差异已随详情返回，切换阶段不再发起查询。 */
  async function readPreview(change: GitChange) {
    /** 固定查询时的仓库实例，切仓后即使路径和令牌相同也不得接收结果。 */
    const repo = repository.value
    if (!repo) return
    selected.value = change
    if (change.status === 'U' && isVisible && !isVisible()) {
      resetPreview()
      return
    }
    /** 令牌属于列表快照，结果到达时同时复核版本和选择序号。 */
    const expected = repo.writeToken
    /** 切换文件或刷新都会推进序号，旧查询不能清除新查询的加载状态。 */
    const request = resetPreview(true)
    /** 结果和错误必须符合相同的交付条件。 */
    const current = () => request === diffRequest && repository.value === repo && repo.writeToken === expected
    try {
      if (change.status === 'U') {
        /** 只接受所选路径的详情，不按数组位置猜测已缺失的阶段。 */
        const detail = await loadGitConflictDetail(projectId, change.path, expected)
        if (!current()) return
        if (detail.path !== change.path) throw new Error('冲突文件已变化，请刷新改动列表。')
        conflict.value = detail
      } else {
        /** 普通文件仍沿用原来的比较层和暂存版本校验。 */
        const result = await loadGitDiff(projectId, change, change.layer === 'staged' ? expected : null)
        if (current()) diff.value = result
      }
    } catch (error) {
      if (current()) {
        /** 桌面通常直接拒绝为中文字符串，浏览器演示或校验失败时则取异常的可读文案。 */
        const reason = error instanceof Error ? error.message : String(error)
        diffError.value = reason || '读取文件失败，请刷新后重试。'
      }
    } finally {
      if (request === diffRequest) diffLoading.value = false
    }
  }

  /** 离开视图时使在途查询失效，避免销毁后触发刷新选中文件的后续查询。 */
  function dispose() {
    discard.dispose()
    fineStage.dispose()
    stopVisibility?.()
    stopUpdates?.()
    ++contextVersion
    ++repositoryRequest
    resetPreview()
  }

  return {
    fineStage, confirmPartial, discard, confirmDiscard,
    repository, directory, repositoryLoading, repositoryError, selected, diff, conflict, diffLoading, diffError,
    reviewingConflict, conflictReview, reviewConflict, cancelConflictReview, confirmConflict, invalidateConflict,
    writing, peerWriting, feedback, message, stagedCount, conflicted, historyRevision,
    open, synchronize, initialize, saveIdentity, fetchRemote, fastForward, applyMerge, pushCurrent, publishBranch, linkUpstream,
    addRemote, switchBranch, manageBranch, changeTag, manageStash, manageWorktree, select, toggleStaged, commit, dispose, finishMerge, aborting,
  }
}
