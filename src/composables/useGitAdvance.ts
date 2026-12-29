import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import { previewGit, type GitRepository } from '@/lib/git'
import {
  loadIncomingDiff, loadIncomingFiles, loadIncomingPage, previewGitAdvance,
  type AdvancePreview, type AdvanceRequest,
} from '@/lib/gitAdvance'
import type { HistoryCommit, HistoryFile } from '@/lib/gitHistory'
import { previewGitPush, type PushPreview } from '@/lib/gitPush'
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
}

/** 与提交历史相同的分页大小，每次只向原生端请求一页。 */
const pageSize = 60

/** 只读比较的方向。快进查看上游独有提交，推送查看本地独有提交。 */
type PreviewDirection = 'advance' | 'push'

/** 预览时锁定两个本地版本，即使 HEAD 不变，刷新引用也会使原确认失效。 */
interface PreviewStamp {
  /** 打开预览时看到的工作树与索引版本。 */ expected: string
  /** 同一次本地引用读回的序号，防止在新上游上复用旧预览。 */ revision: number
}

/** 原生异常为字符串，前端校验错误为 Error，均以正文显示。 */
function messageOf(error: unknown) {
  return error instanceof Error ? error.message : String(error)
}

/** 预览与确认是两个独立步骤。提交列表和最终文件清单并行查询，选文件才取补丁。 */
export function useGitAdvance(ctx: AdvanceContext) {
  /** 面板关闭、切仓或明确重读时，未完成的所有旧请求同时过期。 */
  let sequence = 0
  /** 弹窗、复核、二次确认和实际写入分别管理，任何查询完成都不会自动进入写入。 */
  const opened = ref(false)
  const checking = ref(false)
  const confirming = ref(false)
  const applying = ref(false)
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
  const listing = ref(false)
  const listError = ref('')
  /** 每个弹窗持有独立选择，切换比较不干扰工作台历史页正在阅读的内容。 */
  const commit = useGitCommitDetail(() => ctx.project().id)
  const files = computed(() => commit.selected.value ? commit.detail.value?.files ?? [] : net.value ?? [])
  /** 所有写入条件都要在进入确认与实际点击时成立；演示、过期、分叉和清单不完整时只读。 */
  const canAdvance = computed(() => {
    const view = preview.value
    const repo = ctx.repository.value
    return !outgoing.value && opened.value && ctx.active() && !ctx.updating.value && !checking.value && !applying.value
      && !previewGit && !problem.value && !view?.blockedReason && !!view?.token && !!view.expected
      && repo?.headState === 'branch' && repo.root === view.root && repo.branch === view.branch
      && repo.writeToken === view.expected && ctx.revision.value === view.revision
      && view.ahead === 0 && view.behind > 0
      && view.comparison.base === view.comparison.head && view.comparison.head !== view.comparison.target
      && !!net.value && !listError.value && !pageError.value && commits.value.length > 0 && !paging.value
  })

  /** 清空整批数据和单提交选择，保留外层开关，允许错误页原地重读。 */
  function clear() {
    ++sequence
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
      if (request === sequence) checking.value = false
    }
  }

  /** 单独显示最终确认。返回时保留此前选择，避免用户重新寻找正在检查的文件。 */
  function review() {
    if (canAdvance.value) confirming.value = true
  }

  /** 用户可撤销确认，但不能撤销已经启动的原生快进。 */
  function back() {
    if (!applying.value) confirming.value = false
  }

  /** 只发送用户亲自核对过的版本。失败必须从新预览开始，不能用刷新后的值隐式重试。 */
  async function confirm() {
    const view = preview.value
    if (!confirming.value || !canAdvance.value || !view?.token) return
    const request = sequence
    applying.value = true
    try {
      await ctx.fastForward({ expected: view.expected, token: view.token, target: view.comparison.target })
      if (request === sequence) reset()
    } catch (error) {
      if (request !== sequence) return
      applying.value = false
      clear()
      problem.value = messageOf(error)
    }
  }

  /** 项目、路径、可见性变化立即作废旧请求，包括正在等待的详情和补丁。 */
  watch([() => ctx.project().id, () => ctx.project().path, ctx.active], reset, { flush: 'sync' })
  // 切回窗口或其他标签写入时，仍需用户重新核对目标。单次主动刷新由 inspect 自己读取新版本。
  watch([ctx.revision, ctx.repository, () => ctx.repository.value?.writeToken, ctx.updating], () => {
    if (!opened.value || applying.value || !preview.value) return
    clear()
    problem.value = '工作树或本地引用已刷新，请重新预览后再确认。'
  }, { flush: 'sync' })

  return {
    opened, checking, confirming, applying, preview, outgoing, pushPreview, pushSummary, total, problem, commits, hasMore, paging, pageError,
    net, files, listing, listError, commit, canAdvance, inspect, more, listFiles, showFile,
    review, back, confirm, close, reset,
  }
}
