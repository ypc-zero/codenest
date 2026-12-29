import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import { isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitRepository } from '@/lib/git'
import {
  loadIncomingDiff, loadIncomingFiles, loadIncomingPage, previewGitAdvance,
  type AdvancePreview, type AdvanceRequest,
} from '@/lib/gitAdvance'
import type { HistoryCommit, HistoryFile } from '@/lib/gitHistory'
import { cancelGitPush, previewGitPush, type PushPreview, type PushRequest } from '@/lib/gitPush'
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
  /** 仅在用户二次确认后交由工作台执行普通推送，返回前完成本机状态读回。 */ pushCurrent: (request: PushRequest) => Promise<void>
}

/** 与提交历史相同的分页大小，每次只向原生端请求一页。 */
const pageSize = 60
/** Git 可使用 SHA-1 或 SHA-256 仓库。确认页必须展示完整提交标识，不能拿短标识充当精确范围。 */
const fullOid = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/i

/** 只读比较的方向。快进查看上游独有提交，推送查看本地独有提交。 */
type PreviewDirection = 'advance' | 'push'

/** 预览时锁定两个本地版本，即使 HEAD 不变，刷新引用也会使原确认失效。 */
interface PreviewStamp {
  /** 打开预览时看到的工作树与索引版本。 */ expected: string
  /** 同一次本地引用读回的序号，防止在新上游上复用旧预览。 */ revision: number
}

/** 取消请求只允许发往原始项目和本次已确认的操作，不引用此后激活的标签。 */
interface PendingPush {
  /** 发送推送命令时所在项目的稳定标识。 */ projectId: string
  /** 此次写入独占的 UUID，不能在下一次推送时复用。 */ operationId: string
}

/** 原生异常为字符串，前端校验错误为 Error，均以正文显示。 */
function messageOf(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

/** 预览与确认是两个独立步骤。提交列表和最终文件清单并行查询，选文件才取补丁。 */
export function useGitAdvance(ctx: AdvanceContext) {
  /** 面板关闭、切仓或明确重读时，未完成的所有旧请求同时过期。 */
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
  /** 只有用户点选预览推送时，才按本地独有提交计数并显示远端目标。 */
  const outgoing = computed(() => direction.value === 'push')
  /** 对比端点与写入令牌属于同一份原生快照，禁止用后续刷新结果替换其中任何一项。 */
  const preview = shallowRef<((AdvancePreview | PushPreview) & PreviewStamp) | null>(null)
  /** 推送预览单独列出真实目标，绝不借用获取面板的下拉选择或地址。 */
  const pushPreview = computed(() => {
    /** 原生端仅给推送快照附加真实远端名。 */
    const view = preview.value
    return outgoing.value && view && 'remote' in view ? view : null
  })
  /** 分页与标题共用独有提交总数，分叉时两个方向的数量可能不同。 */
  const total = computed(() => (outgoing.value ? preview.value?.ahead : preview.value?.behind) ?? 0)
  /** 独立说明两侧提交的关系。桌面端若额外限制推送，弹窗会同时保留原始原因。 */
  const pushSummary = computed(() => {
    /** 分支关系只取当前预览，避免使用先前跟踪查询中的旧计数。 */
    const view = pushPreview.value
    if (!view) return ''
    if (view.ahead && view.behind) return '双方已分叉，请先整合上游提交。这里仅展示本地独有的历史。'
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
    if (outgoing.value && changes && !selected) netShown.value = true
  }, { flush: 'post' })
  /** 工作树、引用、写入令牌和完整净变化均须有效。空清单代表两端内容一致，尚未读完则为 null。 */
  const ready = computed(() => {
    /** 精确绑定用户查看的比较快照。 */
    const view = preview.value
    /** 须与确认时工作台的实时状态相符。 */
    const repo = ctx.repository.value
    return opened.value && ctx.active() && !ctx.updating.value && !checking.value && !applying.value
      && !previewGit && !problem.value && !view?.blockedReason && !!view?.token?.trim() && !!view.expected
      && repo?.headState === 'branch' && repo.root === view.root && repo.branch === view.branch
      && repo.writeToken === view.expected && ctx.revision.value === view.revision
      && view.comparison.base === view.comparison.head && view.comparison.head !== view.comparison.target
      && Array.isArray(net.value) && !listing.value && !listError.value && !pageError.value && commits.value.length > 0 && !paging.value
  })
  /** 快进只接受上游单向领先的快照，不能把推送令牌传给快进命令。 */
  const canAdvance = computed(() => !outgoing.value && ready.value && preview.value?.ahead === 0 && preview.value.behind > 0)
  /** 额外检查明确展示给用户的远端和提交范围。桌面端仍独立复核全部配置和令牌。 */
  const pushBlock = computed(() => {
    /** 对没有本地独有提交或已经分叉的情况，由关系摘要和后端原因解释。 */
    const view = pushPreview.value
    if (!view || view.blockedReason || !view.ahead || view.behind) return view?.blockedReason ?? ''
    if (previewGit || !isTauri()) return '浏览器仅支持预览，请在桌面应用中推送。'
    if (!view.token?.trim() || !view.expected || !view.comparison.version) return '推送预检未通过，请重新预览。'
    if (!view.remote?.trim() || view.remote === '.' || !view.upstream || !view.endpoint?.trim()
      || !/^refs\/heads\/.+/.test(view.destination)) return '远端或目标分支不完整，请重新预览。'
    /** 单向领先的净变化必须从已知上游到当前 HEAD，不能以另一共同祖先代替。 */
    const { head, target, base } = view.comparison
    if (!fullOid.test(head) || !fullOid.test(target) || head.length !== target.length || base !== head || head === target) {
      return '推送范围与本地记录不符，请重新预览。'
    }
    if (net.value && !netShown.value) return '请先选择「全部变化」，核对本次推送的完整文件清单。'
    return ''
  })
  /** 只有本地单向领先才允许推送。读取详情或补丁出错时先恢复预览，避免带着未解决的错误确认。 */
  const canPush = computed(() => ready.value && netShown.value && !!pushPreview.value && pushPreview.value.ahead > 0
    && pushPreview.value.behind === 0 && !pushBlock.value && !operation.value
    && !commit.detailLoading.value && !commit.diffLoading.value && !commit.detailError.value && !commit.diffError.value)
  /** 两个确认按钮和最终写入口都直接使用同一套实时校验结果。 */
  const canConfirm = computed(() => outgoing.value ? canPush.value : canAdvance.value)

  /** 清空整批数据和单提交选择，保留外层开关，允许错误页原地重读。 */
  function clear() {
    ++sequence
    readingSnapshot = false
    netShown.value = false
    operation.value = null
    cancelling.value = false
    cancelProblem.value = ''
    checking.value = confirming.value = paging.value = listing.value = hasMore.value = false
    preview.value = net.value = null
    problem.value = pageError.value = listError.value = ''
    commits.value = []
    commit.clearCommit()
  }

  /** 弹窗消失不能撤销已交给原生端的命令，后续结果由原工作台负责显示。 */
  function reset() {
    opened.value = applying.value = false
    clear()
  }

  /** 写入过程中禁止用 Esc 或点击遮罩假装取消。 */
  function close() {
    if (!applying.value) reset()
  }

  /** 分页失败只重试当前页，保持已选提交、父提交和文件不变。 */
  async function more() {
    const view = preview.value
    if (!view || paging.value || !hasMore.value || confirming.value || applying.value) return
    const request = sequence
    paging.value = true
    pageError.value = ''
    try {
      const page = await loadIncomingPage(ctx.project().id, view.comparison, commits.value.length, pageSize)
      if (request !== sequence) return
      /** 页数和继续标记均须匹配原预览，避免把另一方向的结果拼接进来。 */
      const loaded = commits.value.length + page.commits.length
      if (!page.commits.length || loaded > total.value || page.hasMore !== (loaded < total.value)
        || (!commits.value.length && page.commits[0].oid !== view.comparison.target)) {
        throw new Error((outgoing.value ? '本地' : '上游') + '提交清单与预览不符，请重新预览。')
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
    const view = preview.value
    if (!view?.comparison.base || !total.value || listing.value || confirming.value || applying.value) return
    const request = sequence
    listing.value = true
    listError.value = ''
    try {
      const result = await loadIncomingFiles(ctx.project().id, view.comparison)
      if (request === sequence) net.value = result
    } catch (error) {
      if (request === sequence) listError.value = messageOf(error)
    } finally {
      if (request === sequence) listing.value = false
    }
  }

  /** 仅允许选择当前比较清单中的文件，重命名路径由该清单提供。 */
  async function showFile(file: HistoryFile) {
    const view = preview.value
    if (!view || !files.value.includes(file) || confirming.value || applying.value) return
    if (commit.selected.value) return commit.selectFile(file)
    await commit.readPatch(file, () => loadIncomingDiff(ctx.project().id, view.comparison, file))
  }

  /** 只读本机。首次打开指定方向，重新预览保留方向并先让工作台读回当前状态。 */
  async function inspect(refresh = false, mode: PreviewDirection = 'advance') {
    if (!ctx.active() || ctx.updating.value || applying.value || checking.value) return
    clear()
    if (!refresh) direction.value = mode
    opened.value = checking.value = true
    const request = sequence
    try {
      if (refresh) await ctx.synchronize()
      if (request !== sequence) return
      const repo = ctx.repository.value
      if (!repo || ctx.updating.value) throw new Error('工作树状态不可用，请刷新后重新预览。')
      const revision = ctx.revision.value
      /** 原生端从当前分支独立解析跟踪关系，两个入口都只接受项目和工作树版本。 */
      const read = outgoing.value ? previewGitPush : previewGitAdvance
      readingSnapshot = true
      const view = await read(ctx.project().id, repo.writeToken)
      if (request !== sequence) return
      /** 预检期间即使项目未变，窗口激活也可能读到另一条分支或更新后的同名引用。 */
      const current = ctx.repository.value
      if (ctx.updating.value || view.root !== repo.root || view.branch !== repo.branch || ctx.revision.value !== revision
        || current?.writeToken !== repo.writeToken || current.root !== view.root || current.branch !== view.branch) {
        throw new Error('当前分支已变化，请重新预览。')
      }
      preview.value = { ...view, expected: repo.writeToken, revision }
      hasMore.value = total.value > 0
      if (!hasMore.value) net.value = []
      else await Promise.all([more(), listFiles()])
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
        cancelProblem.value = '推送正在启动或已结束。请稍后重试取消或等待结果。'
      }
    } catch {
      if (current !== operation.value) return
      cancelling.value = false
      cancelProblem.value = '未能发送取消请求，请重试取消或等待推送结束。'
    }
  }

  /** 只发送用户亲自核对过的版本。失败必须从新预览开始，不能用刷新后的值隐式重试。 */
  async function confirm() {
    const view = preview.value
    if (!confirming.value || !canConfirm.value || !view?.token) return
    const request = sequence
    applying.value = true
    try {
      if (outgoing.value) {
        /** 同步置忙后才生成标识，连续双击只会产生一个 UUID 和一次写入。 */
        const operationId = crypto.randomUUID()
        operation.value = { projectId: ctx.project().id, operationId }
        await ctx.pushCurrent({ expected: view.expected, token: view.token, operationId })
      } else {
        await ctx.fastForward({ expected: view.expected, token: view.token, target: view.comparison.target })
      }
      if (request === sequence) reset()
    } catch (error) {
      if (request !== sequence) return
      applying.value = false
      clear()
      problem.value = messageOf(error)
    }
  }

  /** 切仓和修正路径立即作废旧面板，迟到的写入结果只由原工作台保存。 */
  watch([() => ctx.project().id, () => ctx.project().path], reset, { flush: 'sync' })
  // 暂时隐藏的标签不能保留未提交的确认。已启动的推送仅隐藏弹窗，回到本标签时仍可明确申请取消。
  watch(ctx.active, active => {
    if (operation.value) opened.value = active
    else reset()
  }, { flush: 'sync' })
  // 切回窗口或其他标签写入时，仍需用户重新核对目标。单次主动刷新由 inspect 自己读取新版本。
  watch([ctx.revision, ctx.repository, () => ctx.repository.value?.writeToken, ctx.updating], () => {
    if (!opened.value || applying.value || (!readingSnapshot && !preview.value)) return
    clear()
    problem.value = '工作树或本地引用已刷新，请重新预览后再确认。'
  }, { flush: 'sync' })

  return {
    opened, checking, confirming, applying, preview, outgoing, pushPreview, pushSummary, total, problem, commits, hasMore, paging, pageError,
    net, files, listing, listError, commit, canAdvance, canPush, canConfirm, inspect, more, listFiles, showFile,
    pushBlock, cancelling, cancelProblem, cancelPush, review, back, confirm, close, reset,
  }
}
