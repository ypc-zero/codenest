import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import { isTauri } from '@tauri-apps/api/core'
import { previewGit, type GitRepository } from '@/lib/git'
import {
  isLinkName, loadGitUpstreamChoices, previewGitUpstream, previewLink, type LinkPreview, type LinkRequest,
} from '@/lib/gitLinkUpstream'
import { branchNameError } from './useGitBranches'

/** 弹窗归属于一个工作台标签。工作台负责跟踪状态判定、写入互斥、结果反馈及读回。 */
interface LinkContext {
  /** 当前标签的项目标识，写入时由工作台再次校验。 */ projectId: () => string
  /** 标签可见且允许用户操作时为真。 */ active: () => boolean
  /** 工作树快照，关联不能用于未出生分支或分离的 HEAD。 */ repository: Readonly<Ref<GitRepository | null>>
  /** 重新读取本机引用时递增，工作树令牌未变化也会使旧预览失效。 */ revision: Readonly<Ref<number>>
  /** 工作台读回或同一工作树上的写操作未结束时为真。 */ updating: Readonly<Ref<boolean>>
  /** 仅当前分支确实没有上游时提供已配置的远端名称，其他状态须为空。 */ remotes: Readonly<Ref<readonly string[]>>
  /** 只在最终确认时调用一次，由工作台持锁并等待原生命令及读回结束。 */ linkUpstream: (request: LinkRequest) => Promise<void>
  /** 对话框退出后将焦点交还给长期存在的工作台入口。 */ restoreFocus: () => void
}

/** 同时接受 Git 的两种完整提交编号，不允许以全零占位符替代真实提交。 */
function fullOid(value: unknown): value is string {
  return typeof value === 'string' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/i.test(value) && !/^0+$/.test(value)
}

/** 两端属于同一对象格式。相同提交的双向计数应当都为零，分叉时允许两侧同时有独立提交。 */
function validComparison(view: LinkPreview) {
  return fullOid(view.head) && fullOid(view.target) && view.head.length === view.target.length
    && Number.isSafeInteger(view.ahead) && view.ahead >= 0 && Number.isSafeInteger(view.behind) && view.behind >= 0
    && (view.head.toLowerCase() === view.target.toLowerCase()) === (view.ahead === 0 && view.behind === 0)
    && typeof view.token === 'string' && (previewLink ? view.token === '' : !!view.token.trim())
}

/** 保留原生端的拒绝原因，即便异常为空也不能让界面退回可确认状态。 */
function messageOf(cause: unknown) {
  return (cause instanceof Error ? cause.message : String(cause ?? '')).trim() || '未能核对上游，请重新读取。'
}

/** 管理一次离线选择、预览及二次确认。只有用户主动选择分支才发起预览，查询结果永远不会触发写操作。 */
export function useGitLinkUpstream(ctx: LinkContext) {
  /** 快照按值记录项目与仓库边界，重新读回同名分支或原地改动远端数组都会产生新快照。 */
  const current = computed(() => {
    /** 当前工作台可能正处于切换项目、切换分支或同树读回期间。 */
    const repo = ctx.repository.value
    /** 由标签确定项目，不能从远端选择器或预览结果反推。 */
    const projectId = ctx.projectId()
    if (!projectId?.trim() || ctx.updating.value || repo?.headState !== 'branch' || !repo.root?.trim()
      || typeof repo.branch !== 'string' || branchNameError(repo.branch) || !Array.isArray(ctx.remotes.value)
      || (!previewLink && (previewGit || !isTauri() || !repo.writeToken?.trim()))) return null
    /** 仅保留本机已有的远端名称，去重后才判定是否为单远端。 */
    const remotes = Object.freeze([...new Set(ctx.remotes.value.filter(isLinkName))])
    if (!remotes.length) return null
    return Object.freeze({ projectId, root: repo.root, branch: repo.branch, expected: repo.writeToken, revision: ctx.revision.value, remotes })
  })
  /** 打开时固定的版本，整个流程不允许用新快照替换其中个别字段。 */
  const source = shallowRef<typeof current.value>(null)
  /** 关闭、换远端、换分支和重新筛选都会撤销上一轮异步读取的回填资格。 */
  let sequence = 0
  /** 关闭动画完成时只为原来的前台标签恢复焦点。 */
  let focusOwner = ''
  /** 弹窗可见性由工作台入口和弹窗关闭事件共同控制。 */
  const opened = ref(false)
  /** 当前关联目标的远端名称，独立于获取和发布面板。 */
  const remote = ref('')
  /** 当前远端已有的本地跟踪分支短名，保持原生端顺序。 */
  const choices = shallowRef<readonly string[]>([])
  /** 筛选词仅用于查找，不会作为分支名传入任何命令。 */
  const search = ref('')
  /** 只有选中列表项后才有值，即使同名分支是唯一候选也不默认选中。 */
  const remoteBranch = ref('')
  /** 当前候选或预览请求尚未返回，切换目标仍可立即发起新的读取。 */
  const loading = ref(false)
  /** 显示和确认始终使用同一个不可变的预览，令牌不展示在界面上。 */
  const preview = shallowRef<Readonly<LinkPreview> | null>(null)
  /** 二次确认期间锁定用户的选择，返回预览才可修改。 */
  const confirming = ref(false)
  /** 等待工作台完成配置写入及读回，独立于外部正在更新的标记。 */
  const applying = ref(false)
  /** 不支持的分支名、无可选远端及非桌面环境均应在入口禁用，避免关闭菜单后没有反馈。 */
  const canOpen = computed(() => !opened.value && !applying.value && ctx.active() && !!current.value)
  /** 失败后仅保留原因，必须手动重新读取并选择分支。 */
  const problem = ref('')
  /** 在内存中搜索整份清单，界面分批显示不影响未展开分支的可检索性。 */
  const filtered = computed(() => {
    /** 只折叠搜索用的文本，保留 Git 引用的大小写和所有路径段。 */
    const query = search.value.trim().toLowerCase()
    return query ? choices.value.filter(name => name.toLowerCase().includes(query)) : choices.value
  })
  /** 只有打开时的原快照仍有效，才能继续操作；刷新后即使令牌未变也必须重新选择。 */
  const available = computed(() => opened.value && ctx.active() && !applying.value && !!source.value && source.value === current.value)
  /** 经过校验的预览允许进入核对页，浏览器可查看内容但永远不能提交。 */
  const canReview = computed(() => available.value && !loading.value && !!preview.value && !problem.value)
  /** 最终写入口额外要求桌面环境和真实的原生令牌。 */
  const canConfirm = computed(() => confirming.value && canReview.value && !previewGit && isTauri() && !!preview.value?.token)
  /** 失败后等工作台读回可用状态，再提供手动重读入口。 */
  const canReload = computed(() => opened.value && ctx.active() && !!current.value && !applying.value && !!problem.value)

  /** 放弃上一次分支选择，也让同一分支先前发出的迟到响应失效。 */
  function clearBranch() {
    ++sequence
    remoteBranch.value = ''
    preview.value = null
    confirming.value = loading.value = false
  }

  /** 同时清除候选和授权快照；传入错误时留在当前弹窗，避免未读提示被工作台刷新覆盖。 */
  function clear(message = '') {
    clearBranch()
    source.value = null
    remote.value = search.value = ''
    choices.value = []
    problem.value = message
  }

  /** 关闭读取中的弹窗允许丢弃响应，但已经交给工作台的写入不能假装取消。 */
  function close() {
    if (applying.value) return
    opened.value = false
    clear()
  }

  /** 远端只能从本次快照中选择。切换时先清除旧候选，再读取目标远端的本地记录。 */
  async function chooseRemote(name: string) {
    /** 发起请求前固定项目和工作树版本，避免异步返回时引用其他标签。 */
    const snapshot = source.value
    if (!snapshot || !available.value || confirming.value || name === remote.value) return
    if (!snapshot.remotes.includes(name)) return clear('远端已变化，请重新读取。')
    clearBranch()
    search.value = ''
    choices.value = []
    remote.value = name
    loading.value = true
    /** 一个序号只属于一次读取，关闭后重开同一远端也不能复用。 */
    const request = sequence
    try {
      /** 候选必须是可识别的短名，完整引用、保留名或格式异常的列表不能进入选择器。 */
      const names = await loadGitUpstreamChoices(snapshot.projectId, snapshot.expected, name)
      if (request !== sequence || !available.value) return
      if (!Array.isArray(names) || names.some(item => !isLinkName(item) || branchNameError(item))) {
        throw new Error('本机跟踪分支清单无效，请重新读取。')
      }
      choices.value = Object.freeze([...new Set(names)])
    } catch (error) {
      if (request === sequence) clear(messageOf(error))
    } finally {
      if (request === sequence) loading.value = false
    }
  }

  /** 初次打开或明确重读时固定快照。多远端没有预选值就等待手选，过期预选也不能自动改投其他远端。 */
  function start(preselected?: string) {
    /** 即使菜单刚刚完成跟踪查询，也要在本次入口重新核对前台和忙碌状态。 */
    const snapshot = current.value
    if (!snapshot || !ctx.active() || applying.value) return
    clear()
    source.value = snapshot
    focusOwner = snapshot.projectId
    opened.value = true
    if (preselected) void chooseRemote(preselected)
    else if (snapshot.remotes.length === 1) void chooseRemote(snapshot.remotes[0])
  }

  /** 入口连续点击只打开一次，不覆盖已经开始的用户选择。 */
  function open(preselected?: string) {
    if (canOpen.value) start(preselected)
  }

  /** 仅手动恢复读取，不自动复用原来的分支、令牌或确认步骤。 */
  function reload() {
    if (canReload.value) start()
  }

  /** 只预览实际选择的可见候选，允许快速改选，任意一端不匹配都拒绝显示和确认。 */
  async function chooseBranch(name: string) {
    /** 分支必须属于同一工作树、同一远端和本轮候选。 */
    const snapshot = source.value
    /** 远端单独保存，不能根据包含斜线的上游显示名称反向拆分。 */
    const selected = remote.value
    if (!snapshot || !available.value || confirming.value || !selected || name === remoteBranch.value) return
    if (!snapshot.remotes.includes(selected) || !filtered.value.includes(name)) return
    clearBranch()
    remoteBranch.value = name
    loading.value = true
    /** 后续再次改选即使回到相同名称，也只能接受最后一次请求的结果。 */
    const request = sequence
    try {
      /** 预览和最终配置必须严格对应当前工作树与用户独立选择的两个名称。 */
      const view = await previewGitUpstream(snapshot.projectId, snapshot.expected, selected, name)
      if (request !== sequence || !available.value) return
      if (view?.root !== snapshot.root || view.branch !== snapshot.branch || view.remote !== selected
        || view.remoteBranch !== name || view.upstream !== selected + '/' + name || !validComparison(view)) {
        throw new Error('上游预览与本次选择不符或数据不完整，请重新读取。')
      }
      preview.value = Object.freeze({ ...view })
    } catch (error) {
      if (request === sequence) clear(messageOf(error))
    } finally {
      if (request === sequence) loading.value = false
    }
  }

  /** 先展示独立确认页。进入或返回均不重新请求，也不会自动执行写入。 */
  function review() {
    if (canReview.value) confirming.value = true
  }

  /** 用户可以在写入前返回选择页，保留原来已核对的分支。 */
  function back() {
    if (!applying.value) confirming.value = false
  }

  /** 仅向原工作台提交已核对的一次性请求。先同步置忙，再等待写入和读回共同结束。 */
  async function confirm() {
    /** 令牌来自预览，工作树版本来自读取候选前固定的快照。 */
    const snapshot = source.value
    /** 一旦写入开始，工作台更新自身状态也不能替换用户看到的两端编号。 */
    const view = preview.value
    if (!canConfirm.value || !snapshot || !view || !ctx.active() || ctx.projectId() !== snapshot.projectId
      || !isTauri() || remote.value !== view.remote || remoteBranch.value !== view.remoteBranch) return
    applying.value = true
    try {
      await ctx.linkUpstream({ expected: snapshot.expected, remote: view.remote, remoteBranch: view.remoteBranch, token: view.token })
      opened.value = false
      clear()
    } catch (error) {
      if (source.value === snapshot && ctx.active()) clear(messageOf(error))
      else clear()
    } finally {
      applying.value = false
    }
  }

  /** 切换项目或标签后，先前弹窗的退出动画不能抢走新焦点。 */
  function restoreFocus() {
    if (opened.value || !ctx.active() || !focusOwner || focusOwner !== ctx.projectId()) return
    focusOwner = ''
    ctx.restoreFocus()
  }

  /** 窗口失焦时外部终端可能更新仓库，必须重新读取候选。已发出的写入继续等待实际结果。 */
  function blur() {
    if (source.value && !applying.value) clear('窗口已失去焦点，请重新读取本机分支。')
  }

  // 筛选词变化即取消旧选中项，避免被隐藏的分支仍处于可确认状态。
  watch(search, () => {
    if (remoteBranch.value && !confirming.value && !applying.value) clearBranch()
  }, { flush: 'sync' })
  // 只有可见弹窗需要关注失焦。作用域销毁时同样移除监听，阻止已卸载标签接收迟到的结果。
  watch(opened, (visible, _, onCleanup) => {
    if (!visible) return
    /** 服务端模板测试不提供窗口对象。 */
    const host = typeof window === 'undefined' ? undefined : window
    host?.addEventListener?.('blur', blur)
    onCleanup(() => {
      host?.removeEventListener?.('blur', blur)
      if (opened.value) {
        focusOwner = ''
        opened.value = false
        clear()
      }
    })
  }, { flush: 'sync' })
  // 切换项目绝不能继承旧选择。正在执行的配置写入仍持有忙碌状态，直到原工作台返回。
  watch(ctx.projectId, () => {
    focusOwner = ''
    opened.value = false
    clear()
  }, { flush: 'sync' })
  // 非前台标签隐藏浮层，只有未结束的写入才允许回到原标签继续显示进度。
  watch(ctx.active, active => {
    if (applying.value && source.value) opened.value = active
    else if (!active) {
      focusOwner = ''
      close()
    }
  }, { flush: 'sync' })
  // 未确认的旧预览必须立即失效。写入会触发工作台自身的读回，不能提前撤掉进度或覆盖失败提示。
  watch(current, () => {
    if (source.value && !applying.value) clear('工作树、分支或本地引用已刷新，请重新读取后选择。')
  }, { flush: 'sync' })

  return {
    opened, canOpen, open, close, restoreFocus, source, remote, choices, search, filtered, remoteBranch, loading, preview,
    confirming, applying, problem, canReload, canReview, canConfirm, chooseRemote, chooseBranch, reload, review, back, confirm,
  }
}
