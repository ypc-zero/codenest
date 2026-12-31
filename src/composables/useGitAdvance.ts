import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import { isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitRepository } from '@/lib/git'
import {
  loadIncomingDiff, loadIncomingFiles, loadIncomingPage, previewGitAdvance, previewGitBranch,
  type AdvancePreview, type AdvanceRequest,
} from '@/lib/gitAdvance'
import type { HistoryCommit, HistoryFile } from '@/lib/gitHistory'
import { mergeConfirmation, startConfirmation, previewGitMerge, type GitMergePreview, type MergeRequest } from '@/lib/gitMerge'
import { cancelGitPush, previewGitPublish, previewGitPush, type PublishRequest, type PushPreview, type PushRequest } from '@/lib/gitPush'
import { useGitCommitDetail } from './useGitCommitDetail'

/** 由工作台提供标签归属、当前版本与写入互斥，预览本身不持有跨项目缓存。 */
interface AdvanceContext {
  /** 同一项目改过路径也需要作废原比较。 */ project: () => { id: string; path: string }
  /** 仅前台、可操作的标签允许打开或确认。 */ active: () => boolean
  /** 当前工作台已有的仓库版本。 */ repository: Readonly<Ref<GitRepository | null>>
  /** 本标签或同工作树的其他标签正在写入或读回。 */ updating: Readonly<Ref<boolean>>
  /** 手动刷新、窗口激活和引用写入完成后递增。 */ revision: Readonly<Ref<number>>
  /** 主动重新预览时先重读工作台，保证使用新的索引版本。 */ synchronize: () => Promise<void>
  /** 由工作台核对互斥、执行快进、刷新历史并保留草稿。 */ fastForward: (request: AdvanceRequest) => Promise<void>
  /** 普通合并独立提交上游主比较和预检令牌，沿用同一个工作台写锁。 */ applyMerge: (request: MergeRequest) => Promise<void>
  /** 仅在用户二次确认后交由工作台执行普通推送，返回前完成本机状态读回。 */ pushCurrent: (request: PushRequest) => Promise<void>
  /** 已检出且未设置上游的普通分支可选的远端名，其他跟踪状态一律为空。 */ publishRemotes: Readonly<Ref<readonly string[]>>
  /** 等待工作台刷新触发的跟踪查询完成，不重复读取或发起获取。 */ waitForTracking: () => Promise<void>
  /** 仅首次发布确认后调用，复用普通推送的互斥和取消机制。 */ publishBranch: (request: PublishRequest) => Promise<void>
}

/** 与提交历史相同的分页大小，每次只向原生端请求一页。 */
const pageSize = 60
/** Git 可使用 SHA-1 或 SHA-256 仓库。确认页必须展示完整提交标识，不能拿短标识充当精确范围。 */
const fullOid = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i

/** Git 两种对象格式下的空树标识。首次发布必须从空树比较，才能展示最终文件全貌。 */
const emptyTrees = new Set([
  '4b825dc642cb6eb9a060e54bf8d69288fbee4904',
  '6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321',
])

/** 打开弹窗的入口决定预检和确认命令。分叉中切换浏览侧不会改变入口。 */
type PreviewDirection = 'advance' | 'push' | 'publish'

/** 只读比较当前展示的独有历史。本地和上游分别对应预览中的领先数和落后数。 */
type ComparisonSide = 'local' | 'upstream'

/** 单独保存进入发布预览时的选择。状态刷新不能把旧选择转交给其他工作树或分支。 */
interface PublishChoice {
  /** 选择发布远端时显示的工作树根目录。 */ root: string
  /** 选择发布远端时实际检出的本地分支。 */ branch: string
  /** 从可用远端名单选出的名称，不允许读取获取选择或由预检响应反填。 */ remote: string
  /** 当时有多个远端时必经手选，单远端自动选择不能在新增远端后继续沿用。 */ explicit: boolean
}

/** 预览时锁定两个本地版本，即使 HEAD 不变，刷新引用也会使原确认失效。 */
interface PreviewStamp {
  /** 打开预览时看到的工作树与索引版本。 */ expected: string
  /** 同一次本地引用读回的序号，防止在新上游上复用旧预览。 */ revision: number
}

/** 预检页独占一种状态，重试立即移除上次的路径或错误。null 表示仍在浏览双向比较。 */
export type MergePanel =
  /** 只等待本次请求，允许取消显示。 */ | { status: 'loading' }
  /** 已通过工作树、分支及两端完整标识校验的结果。 */ | { status: 'ready'; result: GitMergePreview }
  /** IPC 失败或响应失配，不能据此推断冲突。 */ | { status: 'error'; message: string }

/** 取消请求只允许发往原始项目和本次已确认的操作，不引用此后激活的标签。 */
interface PendingPush {
  /** 发送推送命令时所在项目的稳定标识。 */ projectId: string
  /** 此次写入独占的 UUID，不能在下一次推送时复用。 */ operationId: string
}

/** 原生异常为字符串，前端校验错误为 Error，均以正文显示。 */
function messageOf(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

/** 刷新时保留菜单中的引用和提交，以及实际接收改动的工作树与分支。 */
interface BranchChoice {
  /** 本地分支或远端跟踪引用的全名。 */ reference: string
  /** 选择时的完整提交。 */ oid: string
  /** 选择时的工作树。 */ root: string
  /** 接收合入的当前分支。 */ branch: string
}

/** 两侧必须来自同一次预览。只接受完整、互换的端点和相同的基点。 */
function matchesReverse(view: AdvancePreview) {
  /** 旧版原生端和单向预览均可能没有反向范围，仍可阅读默认的一侧。 */
  const { comparison, reverse, ahead, behind } = view
  if (reverse == null) return true
  /** 无唯一基点时两边都必须是 null，不能退回任一端点做整树比较。 */
  const { head, target, base, version } = comparison
  /** 两端和可用基点必须是同一种对象格式的不同提交，全零占位只用于首次发布。 */
  const commits = base === null || behind === 0 ? [head, target] : [head, target, base]
  return Number.isSafeInteger(ahead) && ahead > 0 && Number.isSafeInteger(behind)
    && (behind > 0 || (behind === 0 && !!comparison.reference && base === target))
    && commits.every(oid => typeof oid === 'string' && fullOid.test(oid) && oid.length === head.length && !/^0+$/.test(oid))
    && new Set(commits.map(oid => oid.toLowerCase())).size === commits.length
    && (reverse.initial === undefined || reverse.initial === false)
    && reverse.head === target && reverse.target === head && reverse.base === base
    && !!version?.trim() && !!reverse.version?.trim() && reverse.version !== version
}

/** 预览与确认是两个独立步骤。提交列表和最终文件清单并行查询，选文件才取补丁。 */
export function useGitAdvance(ctx: AdvanceContext) {
  /** 面板关闭、切仓、重新预览或切换独有历史时递增，来回切换到同一端点也不会复用旧请求。 */
  let sequence = 0
  /** 主动重新预览先等工作台完成读回。此后预检尚未返回时，也需要拦截其他来源的刷新。 */
  let readingSnapshot = false
  /** 弹窗、复核、二次确认和实际写入分别管理，任何查询完成都不会自动进入写入。 */
  const opened = ref(false)
  const checking = ref(false)
  const confirming = ref(false)
  const applying = ref(false)
  /** 持有已发出的推送身份，实际推送结束前不能用取消响应提前释放写入锁。 */
  const operation = shallowRef<PendingPush | null>(null)
  /** 正在发送或原生端已经接收取消请求，等待原命令给出最终结果。 */
  const cancelling = ref(false)
  /** 取消申请本身失败只提示用户，不覆盖推送确认页，也不改变推送结果。 */
  const cancelProblem = ref('')
  /** 读取失败或刷新等待时也保留方向，不能把推送重试误作快进预览。 */
  const direction = ref<PreviewDirection>('advance')
  /** 指定分支和默认上游都是合入方向，但必须使用各自的预览与快进命令。 */
  const branchChoice = shallowRef<BranchChoice | null>(null)
  /** 加载或过期时仍保留分支比较的标题。 */
  const comparingBranch = computed(() => !!branchChoice.value)
  /** 发布与普通推送共用本地历史列表和取消入口，写入命令仍须分开。 */
  const outgoing = computed(() => direction.value !== 'advance')
  /** 由用户点击的入口决定方向，绝不根据返回的令牌或标志自动切换。 */
  const publishing = computed(() => direction.value === 'publish')
  /** 刷新和失败后保留原选择，关闭或切换方向即清除。 */
  const publishChoice = shallowRef<PublishChoice | null>(null)
  /** 每次发起都生成新的等待对象，用对象身份隔离同一快照上的取消、重试和迟到回包。 */
  const mergePanel = shallowRef<MergePanel | null>(null)
  /** 只有在上游入口显式发起预检才进入普通合并流程。 */
  const action = computed(() => publishing.value ? '发布' : outgoing.value ? '推送' : mergePanel.value ? '合并' : '快进')
  /** 对比端点与写入令牌属于同一份原生快照，禁止用后续刷新结果替换其中任何一项。 */
  const preview = shallowRef<((AdvancePreview | PushPreview) & PreviewStamp) | null>(null)
  /** 推送预览单独列出真实目标，绝不借用获取面板的下拉选择或地址。 */
  const pushPreview = computed(() => {
    /** 原生端仅给推送快照附加真实远端名。 */
    const view = preview.value
    return outgoing.value && view && 'remote' in view ? view : null
  })
  /** 双方各有独有提交时不允许快进或推送，即使比较响应中出现了写入令牌。 */
  const diverged = computed(() => !!(preview.value?.ahead && preview.value.behind))
  /** 原生端的主比较始终匹配入口，只有浏览另一侧才使用反向范围。 */
  const defaultSide = computed<ComparisonSide>(() => outgoing.value ? 'local' : 'upstream')
  /** 只影响读取，绝不更改原预检方向、推送目标或写入令牌。 */
  const side = ref<ComparisonSide>('upstream')
  /** 翻页、净变化和整批补丁共享原生端签发的同一方向；反向缺失时不能回退到另一侧。 */
  const comparison = computed(() => side.value === defaultSide.value
    ? preview.value?.comparison : preview.value?.reverse)
  /** 分页与标题共用正在浏览的一侧的历史总数。首次发布的 ahead 不能作为实际上传数。 */
  const total = computed(() => (side.value === 'local' ? preview.value?.ahead : preview.value?.behind) ?? 0)
  /** 独立说明两侧提交的关系。桌面端若额外限制推送，弹窗会同时保留原始原因。 */
  const pushSummary = computed(() => {
    /** 分支关系只取当前预览，避免使用先前跟踪查询中的旧计数。 */
    const view = pushPreview.value
    if (!view) return ''
    if (publishing.value) return '包含本分支可达的全部历史和最终文件，实际传输会复用已有对象。未提交的改动不会发布。'
    if (diverged.value) return '双方已分叉，仅可查看本机记录的提交和文件变化。'
    if (view.behind) return '本地落后，没有可推送的提交。可在「预览上游」中查看差异。'
    if (!view.ahead) return '与本机记录的上游已同步，无需推送。'
    return '本地领先 ' + view.ahead + ' 个提交。推送仅包含提交历史，不包含未提交的改动。'
  })
  /** 预检和拒绝提示保留到下一次用户主动重新预览。 */
  const problem = ref('')
  /** 分页只追加当前快照的提交，失败时已加载的行仍然可读。 */
  const commits = shallowRef<HistoryCommit[]>([])
  const hasMore = ref(false)
  const paging = ref(false)
  const pageError = ref('')
  /** 两棵树的最终文件变化与单次提交的文件清单分开保存。 */
  const net = shallowRef<HistoryFile[] | null>(null)
  /** 用户可能在文件查询返回前就选中某次提交。整批清单须在「全部变化」中展示过，才允许进入推送确认。 */
  const netShown = ref(false)
  const listing = ref(false)
  const listError = ref('')
  /** 每个弹窗持有独立选择，切换比较不干扰工作台历史页正在阅读的内容。 */
  const commit = useGitCommitDetail(() => ctx.project().id)
  const files = computed(() => commit.selected.value ? commit.detail.value?.files ?? [] : net.value ?? [])
  // 等视图完成本次更新。查看过全部变化后，仍可直接从同一快照的任一提交或补丁进入确认。
  watch([net, commit.selected], ([changes, selected]) => {
    if (outgoing.value && !diverged.value && changes && !selected) netShown.value = true
  }, { flush: 'post' })

  /** 首次发布只能复用同一分支、同一组有效候选中的选择，不能在目标消失时自动改投其他远端。 */
  function matchesChoice(repo: GitRepository | null, remote: string) {
    /** 对照用户进入预览前的选择，不能用预检返回值本身证明已经手选。 */
    const choice = publishChoice.value
    /** 跟踪状态刷新后，已设置上游、上游缺失或分离 HEAD 的候选清单都会变空。 */
    const names = ctx.publishRemotes.value
    return !!choice && repo?.headState === 'branch' && repo.root === choice.root && repo.branch === choice.branch
      && !!remote && remote === choice.remote && names.includes(remote) && (choice.explicit || names.length === 1)
  }

  /** 在显示、分页和写入前区分普通比较和首次发布，避免把占位标识显示成上游或展示错误的文件范围。 */
  function matchesDirection(view: AdvancePreview | PushPreview) {
    /** 首次发布从空树到本地 HEAD 比较，排除项必须是对应对象格式的全零占位符。 */
    const { initial, head, base, target } = view.comparison
    /** 唯一可接受的来源是菜单选定的引用与提交。当前 HEAD 由桌面端按工作树版本复核。 */
    const choice = branchChoice.value
    if (choice) {
      const { ahead, behind, comparison, reverse } = view
      return !outgoing.value && !('remote' in view) && !initial && !!comparison.version?.trim()
        && view.root === choice.root && view.branch === choice.branch
        && view.upstream === choice.reference && comparison.reference === choice.reference && target === choice.oid
        && fullOid.test(head) && head.length === target.length && !/^0+$/.test(head)
        && Number.isSafeInteger(ahead) && ahead >= 0 && Number.isSafeInteger(behind) && behind >= 0
        && (head === target) === (!ahead && !behind) && (ahead > 0) === !!reverse
        && (ahead > 0 || base === head) && matchesReverse(view)
    }
    if (view.comparison.reference != null) return false
    if (!publishing.value) return (initial === undefined || initial === false) && !/^0+$/.test(head)
    return initial === true && 'remote' in view && matchesChoice(ctx.repository.value, view.remote)
      && view.upstream === view.remote + '/' + view.branch && view.destination === 'refs/heads/' + view.branch
      && Number.isSafeInteger(view.ahead) && view.ahead > 0 && view.behind === 0
      && fullOid.test(target) && !/^0+$/.test(target) && head === '0'.repeat(target.length)
      && !!base && base.length === target.length && emptyTrees.has(base) && base !== target
  }

  /** 工作树、引用、写入令牌和完整净变化均须有效。空清单代表两端内容一致，尚未读完则为 null。 */
  const ready = computed(() => {
    /** 精确绑定用户查看的比较快照。 */
    const view = preview.value
    /** 须与确认时工作台的实时状态相符。 */
    const repo = ctx.repository.value
    return opened.value && ctx.active() && !ctx.updating.value && !checking.value && !applying.value
      && !previewGit && !diverged.value && !view?.reverse && side.value === defaultSide.value
      && !problem.value && !view?.blockedReason && !!view?.token?.trim() && !!view.expected
      && repo?.headState === 'branch' && repo.root === view.root && repo.branch === view.branch
      && repo.writeToken === view.expected && ctx.revision.value === view.revision
      && matchesDirection(view) && (publishing.value || view.comparison.base === view.comparison.head)
      && view.comparison.head !== view.comparison.target
      && Array.isArray(net.value) && !listing.value && !listError.value && !pageError.value && commits.value.length > 0 && !paging.value
  })
  /** 快进只接受上游单向领先的快照，不能把推送令牌传给快进命令。 */
  const canAdvance = computed(() => !outgoing.value && ready.value && preview.value?.ahead === 0 && preview.value.behind > 0)
  /** 额外检查明确展示给用户的远端和提交范围。桌面端仍独立复核全部配置和令牌。 */
  const pushBlock = computed(() => {
    /** 对没有本地独有提交或已经分叉的情况，由关系摘要和后端原因解释。 */
    const view = pushPreview.value
    if (!view || view.blockedReason) return view?.blockedReason ?? ''
    if (!matchesDirection(view)) return '分支或远端已变化，请关闭后重新选择。'
    if (!publishing.value && (!view.ahead || view.behind)) return ''
    if (previewGit || !isTauri()) return '浏览器仅支持预览，请在桌面应用中' + action.value + '。'
    if (!view.token?.trim() || !view.expected || !view.comparison.version?.trim()) return action.value + '预检未通过，请重新预览。'
    if (!view.remote?.trim() || view.remote === '.' || !view.upstream || !view.endpoint?.trim()
      || !/^refs\/heads\/.+/.test(view.destination)) return '远端或目标分支不完整，请重新预览。'
    /** 普通推送从已知上游比较。首次发布的空树范围已随发布方向独立核对。 */
    const { head, target, base } = view.comparison
    if (!publishing.value && (!fullOid.test(head) || !fullOid.test(target) || head.length !== target.length
      || /^0+$/.test(target) || head === target || base !== head)) {
      return '推送范围与本地记录不符，请重新预览。'
    }
    if (net.value && !netShown.value) {
      return publishing.value ? '请先选择「最终文件」，核对发布清单。' : '请先选择「全部变化」，核对本次推送的完整文件清单。'
    }
    return ''
  })
  /** 两种远端写入都要求先展示整批文件，读取详情或补丁出错时必须先恢复预览。 */
  const canSend = computed(() => ready.value && netShown.value && !!pushPreview.value && pushPreview.value.ahead > 0
    && pushPreview.value.behind === 0 && !pushBlock.value && !operation.value
    && !commit.detailLoading.value && !commit.diffLoading.value && !commit.detailError.value && !commit.diffError.value)
  /** 普通推送只允许本地单向领先，不能拿首次发布的令牌调用。 */
  const canPush = computed(() => direction.value === 'push' && canSend.value)
  /** 首次发布须同时满足用户选择、同名分支和全历史比较条件。 */
  const canPublish = computed(() => publishing.value && canSend.value)
  /** 预检只使用已核对的上游分叉快照。浏览器演示没有写入版本，桌面则必须与仓库版本一致。 */
  const mergeSnapshotValid = computed(() => {
    /** 主范围排除当前 HEAD、指向固定上游。浏览侧的 comparison 可能恰好相反。 */
    const view = preview.value
    /** 工作树换分支或重新读回后，禁止沿用同名项目的旧快照。 */
    const repo = ctx.repository.value
    return opened.value && ctx.active() && direction.value === 'advance' && diverged.value && !ctx.updating.value
      && !checking.value && !applying.value && !problem.value
      && !!view?.reverse && !('remote' in view) && !!view.upstream?.trim() && !!view.root?.trim() && !!view.branch?.trim()
      && repo?.headState === 'branch' && repo.root === view.root && repo.branch === view.branch
      && ctx.revision.value === view.revision && repo.writeToken === view.expected && (previewGit || !!view.expected?.trim())
      && matchesDirection(view) && matchesReverse(view)
  })
  /** 二次确认期间不可重新预检，避免替换用户正在核对的身份和令牌。 */
  const canPreviewMerge = computed(() => mergeSnapshotValid.value && !confirming.value)
  /** 已核对的展示数据在写入和工作台读回期间保持可见，不随临时忙碌状态消失。 */
  const mergeDetails = computed(() => {
    /** 净变化只从预检结果读取，不能使用当前浏览侧的文件列表。 */
    const panel = mergePanel.value
    if (panel?.status !== 'ready') return null
    /** 兼容旧桌面端，缺少任意字段时仍可查看只读模拟。 */
    const start = startConfirmation(panel.result)
    if (start) return { ...start, start: true as const }
    /** 无冲突时仍要求完整的提交身份。 */
    const confirmation = mergeConfirmation(panel.result)
    return confirmation && { ...confirmation, paths: panel.result.paths, start: false as const }
  })
  /** 进入确认和实际提交复用同一条件，预检结果不能覆盖当前工作树的只读保护。 */
  const canMerge = computed(() => mergeSnapshotValid.value && !previewGit && isTauri() && !!mergeDetails.value
    && !ctx.repository.value?.mergeState && ctx.repository.value?.changes.length === 0)
  /** 合并页只能执行普通合并，其他预览仍各自校验原签发的令牌。 */
  const canConfirm = computed(() => mergePanel.value ? canMerge.value : canAdvance.value || canPush.value || canPublish.value)

  /** 仅取消显示，原生端自行完成临时对象清理。保留原有提交、父提交和文件选择。 */
  function dismissMerge() {
    if (!confirming.value && !applying.value) mergePanel.value = null
  }

  /** 只响应显式点击，绝不从打开弹窗、刷新或切换历史侧自动触发。 */
  async function checkMerge() {
    /** 绑定当前预览的主范围和工作树版本，不接收组件传入的方向或提交。 */
    const view = preview.value
    if (!view || !canPreviewMerge.value || mergePanel.value?.status === 'loading') return
    /** 与历史分页的序号分开，重新检查不打断原来正在查看的补丁。 */
    const request = { status: 'loading' } as const
    mergePanel.value = request
    /** 即使刷新后仍是相同的 HEAD，也不接收旧预览返回的结果或错误。 */
    const current = () => mergePanel.value === request && preview.value === view && canPreviewMerge.value
    try {
      const result = await previewGitMerge(ctx.project().id, view.expected, view)
      if (current()) mergePanel.value = { status: 'ready', result }
    } catch (error) {
      if (current()) mergePanel.value = { status: 'error', message: messageOf(error) || '无法读取合并预检结果。' }
    }
  }

  /** 同步作废分页、文件及其错误，再由详情控制器作废单提交和补丁，防止同路径或同版本的迟到结果串侧。 */
  function clearRange() {
    ++sequence
    netShown.value = false
    paging.value = listing.value = hasMore.value = false
    net.value = null
    pageError.value = listError.value = ''
    commits.value = []
    commit.clearCommit()
  }

  /** 清空预检和确认状态，保留外层开关，允许错误页原地重读。 */
  function clear() {
    mergePanel.value = null
    clearRange()
    readingSnapshot = false
    operation.value = null
    cancelling.value = false
    cancelProblem.value = ''
    checking.value = confirming.value = false
    preview.value = null
    problem.value = ''
  }

  /** 弹窗消失不能撤销已交给原生端的命令，后续结果由原工作台负责显示。 */
  function reset() {
    opened.value = applying.value = false
    publishChoice.value = null
    branchChoice.value = null
    clear()
  }

  /** 写入过程中禁止用 Esc 或点击遮罩假装取消。 */
  function close() {
    if (!applying.value) reset()
  }

  /** 分页失败只重试当前页，保持已选提交、父提交和文件不变。 */
  async function more() {
    /** 固定发起时的方向，即使用户切回同一侧也要核对请求序号。 */
    const range = comparison.value
    if (!range || paging.value || !hasMore.value || confirming.value || applying.value) return
    const request = sequence
    paging.value = true
    pageError.value = ''
    try {
      const page = await loadIncomingPage(ctx.project().id, range, commits.value.length, pageSize)
      if (request !== sequence) return
      /** 页数和继续标记均须匹配原预览，避免把另一方向的结果拼接进来。 */
      const loaded = commits.value.length + page.commits.length
      if (!page.commits.length || loaded > total.value || page.hasMore !== (loaded < total.value)
        || (!commits.value.length && page.commits[0].oid !== range.target)) {
        throw new Error((side.value === 'local' ? '本地' : comparingBranch.value ? '所选分支' : '上游') + '提交清单与预览不符，请重新预览。')
      }
      commits.value = commits.value.concat(page.commits)
      hasMore.value = page.hasMore
    } catch (error) {
      if (request === sequence) pageError.value = messageOf(error)
    } finally {
      if (request === sequence) paging.value = false
    }
  }

  /** 分叉且无唯一共同祖先时只查看逐次提交，避免把另一侧独有文件列为待删除。 */
  async function listFiles() {
    /** 文件清单只允许从这一侧的确定基点读取。 */
    const range = comparison.value
    if (!range?.base || !total.value || listing.value || confirming.value || applying.value) return
    const request = sequence
    listing.value = true
    listError.value = ''
    try {
      const result = await loadIncomingFiles(ctx.project().id, range)
      if (request === sequence) net.value = result
    } catch (error) {
      if (request === sequence) listError.value = messageOf(error)
    } finally {
      if (request === sequence) listing.value = false
    }
  }

  /** 仅允许选择当前比较清单中的文件，重命名路径由该清单提供。 */
  async function showFile(file: HistoryFile) {
    /** 整批补丁跟随浏览侧，单次提交只按其父提交比较。 */
    const range = comparison.value
    if (!range || !files.value.includes(file) || confirming.value || applying.value) return
    if (commit.selected.value) return commit.selectFile(file)
    if (range.base) await commit.readPatch(file, () => loadIncomingDiff(ctx.project().id, range, file))
  }

  /** 每次进入一侧都从第一页开始，不沿用上一侧的偏移量、文件选择或报错。 */
  async function loadRange() {
    hasMore.value = total.value > 0
    if (!hasMore.value) net.value = []
    else await Promise.all([more(), listFiles()])
  }

  /** 在同一次预检内切换独有历史。允许首批查询尚未结束时切换，避免慢请求锁住另一侧。 */
  async function switchSide(next: ComparisonSide) {
    if (!opened.value || !ctx.active() || ctx.updating.value || confirming.value || applying.value
      || !diverged.value || !preview.value?.reverse || next === side.value) return
    clearRange()
    side.value = next
    await loadRange()
  }

  /** 侧栏入口固定两个身份，刷新时禁止按短名称重新解析或静默改用新提交。 */
  function inspectBranch(reference: string, oid: string) {
    const repo = ctx.repository.value
    return inspect(false, 'advance', '', { reference, oid, root: repo?.root ?? '', branch: repo?.branch ?? '' })
  }

  /** 只读本机。首次打开指定方向，重新预览保留方向并先让工作台读回当前状态。 */
  async function inspect(refresh = false, mode: PreviewDirection = 'advance', remote = '', choice: BranchChoice | null = null) {
    if (!ctx.active() || ctx.updating.value || applying.value || checking.value) return
    /** 主动重读后仍分叉时保留已选的一侧，重新开窗则按入口选择默认侧。 */
    const previousSide = refresh && diverged.value ? side.value : null
    clear()
    if (!refresh) {
      direction.value = mode
      branchChoice.value = choice
      /** 初次进入时固定用户看到的分支和远端，手动重新预览时不能替换任何一项。 */
      const repo = ctx.repository.value
      publishChoice.value = publishing.value && repo && ctx.publishRemotes.value.includes(remote) ? {
        root: repo.root, branch: repo.branch, remote, explicit: ctx.publishRemotes.value.length > 1,
      } : null
    }
    opened.value = checking.value = true
    /** 同一弹窗每次重新预览都会创建新序号，防止等待中的读取覆盖后来选择。 */
    const request = sequence
    try {
      if (refresh) await ctx.synchronize()
      if (refresh && publishing.value && request === sequence) await ctx.waitForTracking()
      if (request !== sequence) return
      /** 重新预览可能已经更新本地状态，后续所有查询必须绑定这一份版本。 */
      const repo = ctx.repository.value
      if (!repo || ctx.updating.value) throw new Error('工作树状态不可用，请刷新后重新预览。')
      /** 与仓库版本分开核对本地引用的刷新序号。 */
      const revision = ctx.revision.value
      /** 首次发布没有现成上游，必须把开窗前的选择交给独立的原生预检。 */
      const selected = publishChoice.value?.remote ?? ''
      if (publishing.value && !matchesChoice(repo, selected)) {
        throw new Error('当前分支或发布远端已变化，请关闭后重新选择。')
      }
      readingSnapshot = true
      /** 只从当前标签取得项目标识，普通推送与快进从不传入手选的远端。 */
      const projectId = ctx.project().id
      /** 即使重新读取成功，也不能把原选择交给另一个当前分支。 */
      const source = branchChoice.value
      if (source && (repo.root !== source.root || repo.branch !== source.branch || repo.headState !== 'branch'
        || !/^refs\/(?:heads\/.+|remotes\/[^/]+\/.+)$/.test(source.reference)
        || !fullOid.test(source.oid) || /^0+$/.test(source.oid))) {
        throw new Error('当前分支或所选引用无效，请关闭后重新选择分支。')
      }
      /** 预检和最终确认使用同一入口，禁止因切换浏览侧或预检失败自动换用其他命令。 */
      const view = source ? await previewGitBranch(projectId, repo.writeToken, source.reference, source.oid)
        : publishing.value ? await previewGitPublish(projectId, repo.writeToken, selected)
        : outgoing.value ? await previewGitPush(projectId, repo.writeToken) : await previewGitAdvance(projectId, repo.writeToken)
      if (request !== sequence) return
      /** 预检期间即使项目未变，窗口激活也可能读到另一条分支或更新后的同名引用。 */
      const current = ctx.repository.value
      if (ctx.updating.value || view.root !== repo.root || view.branch !== repo.branch || ctx.revision.value !== revision
        || current?.writeToken !== repo.writeToken || current.root !== view.root || current.branch !== view.branch) {
        throw new Error('当前分支已变化，请重新预览。')
      }
      if (!matchesDirection(view)) throw new Error(view.blockedReason || action.value + '预览与所选目标不符，请重新预览。')
      if (!matchesReverse(view)) throw new Error('分叉比较的端点或共同祖先不一致，请重新预览。')
      // 当前分支单向领先时，主方向为空，直接展示原生端签发的反向历史。
      side.value = source && view.ahead && !view.behind ? 'local' : view.reverse && previousSide ? previousSide : defaultSide.value
      preview.value = { ...view, expected: repo.writeToken, revision }
      // 分叉的两侧历史只供浏览，合并预检有自己的加载状态。
      if (diverged.value) readingSnapshot = checking.value = false
      await loadRange()
    } catch (error) {
      if (request === sequence) problem.value = messageOf(error)
    } finally {
      if (request === sequence) readingSnapshot = checking.value = false
    }
  }

  /** 单独显示最终确认。返回时保留此前选择，避免用户重新寻找正在检查的文件。 */
  function review() {
    if (canConfirm.value) confirming.value = true
  }

  /** 返回预览不会发送请求；写入期间需要等待原生命令结束。 */
  function back() {
    if (!applying.value) confirming.value = false
  }

  /** 取消只发送一次申请。命令尚未登记或申请失败时可手动重试取消，绝不重试推送。 */
  async function cancelPush() {
    /** 按对象身份核对回执，迟到的取消结果不能改写新任务的提示。 */
    const current = operation.value
    if (!current || !opened.value || !ctx.active() || cancelling.value) return
    cancelling.value = true
    cancelProblem.value = ''
    try {
      /** 已接收取消请求也可能已经写入远端，继续以原推送任务的结果为准。 */
      const accepted = await cancelGitPush(current.projectId, current.operationId)
      if (current === operation.value && !accepted) {
        cancelling.value = false
        cancelProblem.value = action.value + '正在启动或已结束。请稍后重试取消或等待结果。'
      }
    } catch {
      if (current !== operation.value) return
      cancelling.value = false
      cancelProblem.value = '未能发送取消请求，请重试取消或等待' + action.value + '结束。'
    }
  }

  /** 只发送用户亲自核对过的版本。失败必须从新预览开始，不能用刷新后的值隐式重试。 */
  async function confirm() {
    /** 二次确认时仍要核对原生初始标志和原始远端，禁止混用普通推送、快进和发布令牌。 */
    const view = preview.value
    if (!confirming.value || applying.value || !view) return
    if (!matchesDirection(view)) {
      clear()
      problem.value = action.value + '目标或范围已变化，请重新预览。'
      return
    }
    /** 分叉时快进令牌通常为空，即使存在也只接受独立预检签发的令牌。 */
    const token = mergePanel.value ? mergeDetails.value?.token : view.token
    if (!canConfirm.value || !token) return
    /** 原项目已关闭或切换时，不再把结果写回这个弹窗。 */
    const request = sequence
    applying.value = true
    try {
      if (mergePanel.value) {
        // 无论用户从哪一侧历史进入，始终使用上游预览的主范围。
        await ctx.applyMerge({ expected: view.expected, comparison: view.comparison, token,
          ...(mergeDetails.value?.start ? { start: true as const } : {}) })
      } else if (outgoing.value) {
        /** 同步置忙后才生成标识，连续双击只会产生一个 UUID 和一次写入。 */
        const operationId = crypto.randomUUID()
        operation.value = { projectId: ctx.project().id, operationId }
        /** 只有通过首次发布校验的显式选择才能进入发布命令，不能回退到普通推送。 */
        const payload = { expected: view.expected, token, operationId }
        if (publishing.value) {
          if (!publishChoice.value) throw new Error('请重新选择发布远端。')
          await ctx.publishBranch({ ...payload, remote: publishChoice.value.remote })
        } else await ctx.pushCurrent(payload)
      } else {
        await ctx.fastForward({ expected: view.expected, token, target: view.comparison.target,
          ...(branchChoice.value ? { reference: branchChoice.value.reference } : {}) })
      }
      if (request === sequence) reset()
    } catch (error) {
      if (request !== sequence) return
      applying.value = false
      clear()
      problem.value = messageOf(error)
    }
  }

  /** 离开窗口时立即撤销合并预检和令牌，避免在等候工作台重新激活之前确认。 */
  function invalidateMerge() {
    if (!mergePanel.value || applying.value) return
    clear()
    problem.value = '窗口已失焦，请重新预览后再确认合并。'
  }

  /** 浏览器或桌面容器隐藏页面时可能没有发出窗口失焦事件。 */
  function visibilityChanged() {
    if (document.hidden) invalidateMerge()
  }

  // 仅在预检及确认页监听，写入一旦开始必须等待原命令完成。
  watch(() => !!mergePanel.value, (visible, _, onCleanup) => {
    if (!visible || typeof window === 'undefined') return
    window.addEventListener?.('blur', invalidateMerge)
    if (typeof document !== 'undefined') document.addEventListener('visibilitychange', visibilityChanged)
    onCleanup(() => {
      window.removeEventListener?.('blur', invalidateMerge)
      if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', visibilityChanged)
    })
  }, { flush: 'sync' })

  /** 切仓和修正路径立即作废旧面板，迟到的写入结果只由原工作台保存。 */
  watch([() => ctx.project().id, () => ctx.project().path], reset, { flush: 'sync' })
  // 暂时隐藏的标签不能保留未提交的确认。已启动的推送仅隐藏弹窗，回到本标签时仍可明确申请取消。
  watch(ctx.active, active => {
    if (operation.value) opened.value = active
    else reset()
  }, { flush: 'sync' })
  // 切回窗口或其他标签写入时，仍需用户重新核对目标。单次主动刷新由 inspect 自己读取新版本。
  watch([ctx.revision, ctx.repository, () => ctx.repository.value?.writeToken, ctx.updating,
    // 即使调用方原地更新仓库对象，旧工作树、分支或分离 HEAD 的判断也必须立即作废。
    () => ctx.repository.value?.root, () => ctx.repository.value?.branch, () => ctx.repository.value?.headState,
    () => ctx.repository.value?.mergeState?.phase, () => ctx.repository.value?.changes.length], () => {
    if (!opened.value || applying.value || (!readingSnapshot && !preview.value)) return
    clear()
    problem.value = '工作树或本地引用已刷新，请重新预览后再确认。'
  }, { flush: 'sync' })

  return {
    comparingBranch, inspectBranch,
    opened, checking, confirming, applying, preview, outgoing, publishing, action, pushPreview, pushSummary, total, problem,
    diverged, side, comparison, switchSide, canPreviewMerge, mergePanel, mergeDetails, canMerge, checkMerge, dismissMerge,
    commits, hasMore, paging, pageError, net, files, listing, listError, commit, canAdvance, canPush, canPublish, canConfirm, inspect, more, listFiles, showFile,
    pushBlock, cancelling, cancelProblem, cancelPush, review, back, confirm, close, reset,
  }
}
