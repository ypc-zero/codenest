import { computed, ref, watch, type Ref } from 'vue'
import { previewGit, type GitRepository } from '@/lib/git'
import {
  cancelGitFetch, loadGitTracking, previewGitFetch,
  type FetchPreview, type FetchRequest, type GitTracking,
} from '@/lib/gitRemote'

/** 远端面板只管理展示和确认。真正的获取交给工作台，在同一写入锁内完成。 */
interface RemoteContext {
  /** 项目标识与当前路径，修改路径相当于切换仓库。 */ project: () => { id: string; path: string }
  /** 只为可操作的前台项目发起查询和写入。 */ active: () => boolean
  /** 当前工作树快照，切仓和手动刷新期间可能短暂为空。 */ repository: Readonly<Ref<GitRepository | null>>
  /** 其他标签或当前标签正在写入或核对状态。 */ updating: Readonly<Ref<boolean>>
  /** 焦点恢复、提交、分支变化或刷新引用时递增。 */ revision: Readonly<Ref<number>>
  /** 交由工作台处理互斥、反馈以及完成后的引用同步。 */ fetchRemote: (request: FetchRequest) => Promise<void>
}

/** 缺失的引用和无法计算的数量不能显示为同步。这里描述的是本机最近一次看到的状态。 */
export function trackingSummary(item: GitTracking): string {
  if (item.state === 'unborn') return '尚无首次提交，无法比较上游。'
  if (item.state === 'detached') return '当前处于分离 HEAD，没有检出本地分支。'
  if (item.state === 'none') return item.remotes.length ? '当前分支未设置上游。' : '此仓库尚未配置远端。'
  if (item.state === 'gone') return item.upstreamRemote === '.'
    ? '跟踪的本地分支已不存在，请恢复该分支或重新设置上游。'
    : '本机找不到上游引用，请获取后再核对跟踪设置。'
  if (item.state !== 'tracking' || item.ahead === null || item.behind === null) return '无法确定与上游的差异。'
  if (!item.ahead && !item.behind) return '与本地记录的上游一致。'
  const parts: string[] = []
  if (item.ahead) parts.push('领先 ' + item.ahead + ' 个提交')
  if (item.behind) parts.push('落后 ' + item.behind + ' 个提交')
  return (parts.length > 1 ? '双方已分叉，' : '') + parts.join('，') + '。'
}

/** 当前上游优先。多远端且上游不明确时需要用户选择，避免误连第一个远端。 */
function preferredRemote(item: GitTracking) {
  if (item.upstreamRemote && item.remotes.includes(item.upstreamRemote)) return item.upstreamRemote
  return item.remotes.length === 1 ? item.remotes[0] : ''
}

/** 原生命令返回中文字符串，本地校验抛出 Error。两者都只显示给用户的提示正文。 */
function messageOf(cause: unknown) {
  return cause instanceof Error ? cause.message : String(cause)
}

/** 将跟踪查询与获取预览分开计数，晚到的结果不能改变用户已经确认的目标。 */
export function useGitRemote(ctx: RemoteContext) {
  /** 当前工作树的上游快照，只有本地查询可以赋值。 */
  const tracking = ref<GitTracking | null>(null)
  /** 正在读取上游关系，期间其他 Git 浏览操作仍可用。 */
  const loading = ref(false)
  /** 无法读取本地跟踪信息时仍允许从面板手动重试。 */
  const error = ref('')
  /** 面板关闭即作废本轮预览。 */
  const opened = ref(false)
  /** 只有侧栏入口已明确指定一个获取目标，顶栏仍按当前上游或唯一远端给出默认值。 */
  let fromResource = false
  /** 待获取的远端，不随用户切换远端而改变当前分支的实际上游。 */
  const selected = ref('')
  /** 多远端时只有用户操作「发布至」才能赋值。获取预检和默认获取目标均不能代选。 */
  const chosenPublishRemote = ref('')
  /** 最后一次用户可见的预览和发起时的工作树版本。 */
  const preview = ref<(FetchPreview & { expected: string }) | null>(null)
  /** 正在核对目标，禁止在旧预览上执行确认。 */
  const checking = ref(false)
  /** 预检错误及获取后的拒绝原因保留到用户手动重试。 */
  const problem = ref('')
  /** 进行中的任务与项目绑定，切换项目后取消请求也只能发给原任务。 */
  const operation = ref<{ projectId: string; id: string } | null>(null)
  /** 取消只是一个请求。收到原命令的最终结果后才允许再次获取。 */
  const cancelling = ref(false)
  /** 当前任务发起时的项目身份，路径修正也会令旧查询失效。 */
  const projectKey = computed(() => JSON.stringify([ctx.project().id, ctx.project().path]))
  /** 本地跟踪状态与当前工作树的根目录、分支、引用刷新版本共同绑定。 */
  const statusKey = computed(() => {
    const repo = ctx.repository.value
    return repo && JSON.stringify([projectKey.value, repo.root, repo.headState, repo.branch, ctx.revision.value])
  })
  /** 已处理的本地查询，避免仅暂存文件时反复计算提交图。 */
  let readKey: string | null = null
  /** 重新预览发布时等待本轮跟踪读回，避免抢在新状态到达前复用旧的无上游结论。 */
  let trackingRead: Promise<void> | undefined
  /** 每次状态读取、预检分别递增，以处理关闭、切换、迟到的异步结果。 */
  let readSequence = 0
  let checkSequence = 0
  /** 获取进行时允许取消和最小化，不能改变本轮目标。 */
  const fetching = computed(() => !!operation.value)
  /** 只有当前工作树已检出的普通分支确实无上游时才可发布；点号表示本地，不能作为发布目标。 */
  const publishRemotes = computed(() => {
    /** 重新核对工作树身份，以免状态切换期间短暂露出旧分支的发布入口。 */
    const repo = ctx.repository.value
    /** 仅使用已完成的本机跟踪查询，缺失上游引用和未设置上游是不同状态。 */
    const item = tracking.value
    if (loading.value || error.value || readKey !== statusKey.value || repo?.headState !== 'branch'
      || item?.headState !== 'branch' || item.state !== 'none' || item.upstream
      || item.root !== repo.root || item.branch !== repo.branch) return []
    return item.remotes.filter(name => name.trim() && name !== '.')
  })
  /** 唯一的可选远端自动选中；多远端时每次打开都从空选项开始。 */
  const publishRemote = computed(() => {
    /** 按当前候选名单复核之前的手选值，不能使用已移除的远端。 */
    const names = publishRemotes.value
    if (names.length === 1) return names[0]
    return names.includes(chosenPublishRemote.value) ? chosenPublishRemote.value : ''
  })
  /** 顶栏的短提示与读屏说明共享真实的跟踪状态。 */
  const summary = computed(() => tracking.value ? trackingSummary(tracking.value) : error.value || '正在读取本地引用…')
  const label = computed(() => {
    const item = tracking.value
    if (!item) return error.value ? '重试' : '远端'
    if (item.state === 'tracking' && item.ahead !== null && item.behind !== null) {
      return '↑' + item.ahead + ' ↓' + item.behind
    }
    if (item.state === 'gone') return '上游缺失'
    if (!item.remotes.length) return '无远端'
    return item.state === 'none' ? '无上游' : '远端'
  })
  /** 确认要求当前工作树与预览完全一致，开发演示即使有预览也永远只读。 */
  const canConfirm = computed(() => {
    const view = preview.value
    const repo = ctx.repository.value
    return !previewGit && opened.value && ctx.active() && !ctx.updating.value && !loading.value
      && !fetching.value && !checking.value && !!view?.token && !!repo && !!repo.writeToken
      && view.expected === repo.writeToken && view.root === repo.root && view.remote === selected.value
      && !problem.value && readKey === statusKey.value && !!tracking.value?.remotes.includes(view.remote)
  })

  /** 丢弃敏感操作前的确认状态，不保留完整连接信息或重试请求。 */
  function invalidatePreview() {
    ++checkSequence
    checking.value = false
    preview.value = null
  }

  /** 面板关闭不终止已明确发出的获取，用户可从同一顶栏再次打开并取消。 */
  function close() {
    opened.value = false
    fromResource = false
    chosenPublishRemote.value = ''
    if (fetching.value) return
    invalidatePreview()
    problem.value = selected.value = ''
  }

  /** 发布选择只接受面板列出的远端名，切换选项不发起任何预检或联网命令。 */
  function choosePublish(remote: string) {
    if (!opened.value || !ctx.active() || ctx.updating.value || fetching.value) return
    chosenPublishRemote.value = publishRemotes.value.includes(remote) ? remote : ''
  }

  /** 只读取本机配置。每次改变目标都必须撤销前一个预览并重新核对。 */
  async function choose(remote: string) {
    if (fetching.value) return
    invalidatePreview()
    selected.value = remote
    problem.value = ''
    const repo = ctx.repository.value
    if (!remote || !opened.value || !ctx.active() || !repo || ctx.updating.value
      || !tracking.value?.remotes.includes(remote)) return
    const current = checkSequence
    checking.value = true
    try {
      const result = await previewGitFetch(ctx.project().id, remote, repo.writeToken)
      if (current !== checkSequence) return
      if (result.remote !== remote || result.root !== repo.root || ctx.repository.value?.writeToken !== repo.writeToken) {
        throw new Error('仓库或获取目标已变化，请重新核对。')
      }
      preview.value = { ...result, expected: repo.writeToken }
    } catch (cause) {
      if (current === checkSequence) problem.value = messageOf(cause)
    } finally {
      if (current === checkSequence) checking.value = false
    }
  }

  /** 记录本轮查询，首次发布重新预览可复用它，不额外发起一次跟踪读取。 */
  function read() {
    trackingRead = readTracking()
  }

  /** 等待工作台刷新已经触发的跟踪查询。此处不能自行获取远端或自动选择发布目标。 */
  async function waitForTracking() {
    await trackingRead
  }

  /** 查询当前上游。重新打开时只刷新本地视图，任何回调都不触发实际联网。 */
  async function readTracking() {
    const repo = ctx.repository.value
    const key = statusKey.value
    if (!repo || !key || !ctx.active() || ctx.updating.value || fetching.value) return
    const request = ++readSequence
    invalidatePreview()
    chosenPublishRemote.value = ''
    loading.value = true
    error.value = ''
    readKey = key
    try {
      const result = await loadGitTracking(ctx.project().id)
      if (request !== readSequence || key !== statusKey.value) return
      if (repo.root !== result.root || repo.branch !== result.branch || repo.headState !== result.headState) {
        throw new Error('检出状态已变化，请刷新仓库后重试。')
      }
      tracking.value = result
      if (opened.value && !problem.value) {
        // 已显式指定的远端若被外部删除，不得改为预览另一个默认目标。
        if (fromResource && selected.value && !result.remotes.includes(selected.value)) {
          selected.value = ''
          problem.value = '所选远端已不存在，请重新选择。'
          return
        }
        const remote = result.remotes.includes(selected.value) ? selected.value : preferredRemote(result)
        // 预检有自己的序号和忙碌状态。改选远端后，旧预检不能继续阻塞当前目标。
        void choose(remote)
      }
    } catch (cause) {
      if (request === readSequence && key === statusKey.value) {
        tracking.value = null
        error.value = messageOf(cause)
      }
    } finally {
      if (request === readSequence) {
        loading.value = false
        if (key !== statusKey.value) readKey = null
      }
    }
  }

  /** 面板按需核对本地配置，刚好有状态请求时共享该次结果。 */
  function open(remote?: string) {
    if (!ctx.active() || !ctx.repository.value || (ctx.updating.value && !fetching.value)) return
    fromResource = !!remote
    if (remote && !fetching.value) {
      invalidatePreview()
      problem.value = ''
      selected.value = remote
    }
    opened.value = true
    if (!fetching.value && !loading.value) void read()
  }

  /** 失败后只重做核对，重新联网仍需用户再次点击确认。 */
  function retry() {
    if (fetching.value || ctx.updating.value || !opened.value) return
    problem.value = ''
    void read()
  }

  /** 取消请求必须命中原任务标识。失败时仍保留面板，等待实际进程退出。 */
  async function cancel() {
    const current = operation.value
    if (!current || cancelling.value) return
    cancelling.value = true
    try {
      const accepted = await cancelGitFetch(current.projectId, current.id)
      if (operation.value === current && !accepted) {
        cancelling.value = false
        problem.value = '任务正在启动或已结束，请稍后核对。'
      }
    } catch {
      if (operation.value === current) {
        cancelling.value = false
        problem.value = '未能发送取消请求，请重试或等待获取结束。'
      }
    }
  }

  /** 直接使用用户看到的目标和版本，入口同步置忙，双击也只会生成一次任务。 */
  async function confirm() {
    const view = preview.value
    if (!view || !canConfirm.value) return
    const id = crypto.randomUUID()
    operation.value = { projectId: ctx.project().id, id }
    problem.value = ''
    try {
      await ctx.fetchRemote({ remote: view.remote, expected: view.expected, token: view.token, operationId: id })
      if (operation.value?.id === id) opened.value = false
    } catch (cause) {
      if (operation.value?.id === id && opened.value) problem.value = messageOf(cause)
    } finally {
      if (operation.value?.id === id) {
        operation.value = null
        cancelling.value = false
        invalidatePreview()
        if (!opened.value) close()
        readKey = null
      }
    }
  }

  /** 离开原项目后停止本标签的查询，并向原本机任务申请取消，迟到结果不进入新项目。 */
  function reset() {
    if (operation.value) void cancel()
    operation.value = null
    cancelling.value = false
    ++readSequence
    readKey = null
    trackingRead = undefined
    tracking.value = null
    loading.value = false
    error.value = ''
    close()
  }

  watch(projectKey, reset, { flush: 'sync' })
  // 只有前台标签为引用变化付出查询成本。后台移走的仓库不能继续展示过期的确认入口。
  watch(() => [ctx.active(), ctx.updating.value, statusKey.value, ctx.repository.value?.writeToken, fetching.value], () => {
    // 读回可能重建同名分支的相同版本。主动撤销在途查询，否则相同的键会让旧请求阻止新预检。
    if (!fetching.value && ctx.updating.value && (loading.value || checking.value)) {
      ++readSequence
      readKey = null
      loading.value = false
      invalidatePreview()
    }
    if (!ctx.active()) {
      close()
      return
    }
    if (ctx.updating.value || fetching.value) return
    const repo = ctx.repository.value
    if (!repo) {
      reset()
      return
    }
    if (tracking.value && (tracking.value.root !== repo.root || tracking.value.branch !== repo.branch
      || tracking.value.headState !== repo.headState)) {
      tracking.value = null
      close()
    }
    if (readKey !== statusKey.value) void read()
    else if (opened.value && selected.value && !problem.value && !loading.value && !checking.value
      && preview.value?.expected !== repo.writeToken) void choose(selected.value)
  }, { immediate: true })

  return { opened, tracking, selected, publishRemotes, publishRemote, choosePublish, waitForTracking,
    preview, checking, loading, error, problem, summary, label,
    fetching, cancelling, canConfirm, open, close, retry, choose, confirm, cancel, reset }
}
