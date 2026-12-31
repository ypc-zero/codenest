import { computed, getCurrentScope, onScopeDispose, reactive, ref, shallowRef, watch, type Ref } from 'vue'
import { previewGit, type GitRepository } from '@/lib/git'
import {
  addRemoteProblem, canAddGitRemote, exampleAddress, previewGitAddRemote, previewGitEditRemote, remoteAddressProblem, remoteNameProblem,
  type AddRemoteRequest, type AddRemoteSummary, type EditRemoteSummary,
} from '@/lib/gitAddRemote'

/** 工作台持有仓库数据和写入互斥，弹窗只在本次会话里管理输入、预览与用户确认。 */
interface AddRemoteContext {
  /** 当前标签绑定的稳定项目标识，不从仓库路径推断。 */ projectId: () => string
  /** 标签必须仍在前台且允许接收操作。 */ active: () => boolean
  /** 当前工作树快照，分离 HEAD 和没有首次提交的工作树也可以新增配置。 */ repository: Readonly<Ref<GitRepository | null>>
  /** 工作台手动刷新、切回窗口或读回引用时变化的版本号。 */ revision: Readonly<Ref<number>>
  /** 本标签或其他标签正在写入或重新查询时禁止发起新操作。 */ updating: Readonly<Ref<boolean>>
  /** 已配置的远端名，仅用来核对编辑目标、提示重名和选择默认名称，不含连接地址。 */ remotes: Readonly<Ref<readonly string[]>>
  /** 仓库读回后远端清单可能仍未返回。允许编辑，清单就绪前不能发起下一次预检。 */ readingRemotes: Readonly<Ref<boolean>>
  /** 经用户确认后交给原工作台串行写入并读回，不由弹窗发起获取。 */ addRemote: (request: AddRemoteRequest) => Promise<void>
  /** 退出动画完成后将键盘焦点交还给仍可见的「远端与上游」入口。 */ restoreFocus: () => void
}

/** 编辑、只读预检、核对摘要以及不可中断的写入，任何阶段都不能隐式跳到写入。 */
type AddRemotePhase = 'edit' | 'checking' | 'review' | 'writing'

/** 只在控制器内部保存本次确认所需的身份和令牌，不复制输入框内的原始地址。 */
interface Confirmation {
  /** 预检发起时的项目，防止响应归入另一标签。 */ projectId: string
  /** 预检时看到的工作树版本，不得替换为新一次刷新取得的版本。 */ expected: string
  /** 即使工作树版本没变，重新读取引用也会使确认失效。 */ revision: number
  /** 仅一次写入可用的原生预检令牌，不能传入展示组件。 */ token: string
}

/** 一个工作台标签独占一个控制器。关闭、切仓或卸载时释放草稿，不进入持久化状态。 */
export function useGitAddRemote(ctx: AddRemoteContext) {
  /** 仅在当前标签由用户显式打开，写入期间关闭请求会被忽略。 */
  const opened = ref(false)
  /** 独立步骤保证表单提交只能预览，写入必须另行确认。 */
  const phase = ref<AddRemotePhase>('edit')
  /** 只有打开时可指定要修改的名称。不能依赖可变的输入框来选择操作或切换目标。 */
  const editTarget = ref<string>()
  /** 编辑目标不对外暴露写权限，未指定时保留原有新增流程。 */
  const editing = computed(() => editTarget.value !== undefined)
  /** 输入值是地址在弹窗中的唯一来源，确认时直接转交工作台并立即清空。 */
  const input = reactive({
    /** 编辑时固定为选中的名称。新增时若已有 origin 则留空等待填写。 */ remote: '',
    /** 未经修剪或重写的地址，只在编辑页绑定到输入框。 */ address: '',
  })
  /** 界面只拿到经过核对的脱敏摘要，不能修改任何实际写入参数。 */
  const preview = shallowRef<Readonly<AddRemoteSummary | EditRemoteSummary> | null>(null)
  /** 只保存固定中文指导，不保存异常对象、地址或原生输出。 */
  const problem = ref('')
  /** 演示页和普通浏览器都不能编辑真实地址，只有演示页提供固定示例。 */
  const native = canAddGitRemote()
  /** 原有名称可能采用不同的大小写，不能通过修改大小写继续使用同一名称。 */
  const originTaken = computed(() => ctx.remotes.value.some(name => name.toLowerCase() === 'origin'))
  /** 写入期间包括工作台互斥检查与读回，所有关闭方式共用这一条件。 */
  const busy = computed(() => phase.value === 'writing')
  /** 新增时允许暂留空白，已有远端则必须始终与打开时的目标一致。 */
  const nameError = computed(() => input.remote || editing.value ? nameProblem() : '')
  /** 提示中不能包含用户可能误贴的账号、口令或仓库目录。 */
  const addressError = computed(() => input.address ? remoteAddressProblem(input.address) : '')
  /** 预览与写入共用失效序号，关闭后即便重新打开同一仓库也不能复用旧响应。 */
  let sequence = 0
  /** 核对页专属的确认信息，在失焦、返回、刷新或实际提交时同步销毁。 */
  let confirmation: Confirmation | null = null
  /** 工作台刷新会先清空再填入仓库对象，保留开窗时的根目录用于辨别真正的切仓。 */
  let openedRoot = ''
  /** 只有用户主动退出或同一工作树写入成功时才恢复焦点，切换标签时不能抢焦点。 */
  let focusProject = ''

  /** 仅豁免正在修改的那个精确名称，仍拦截大小写冲突、重复名称和重叠的跟踪引用。 */
  function nameProblem() {
    /** 远端消失或同名异形时不能自动选择其他远端，也不能降级成新增。 */
    const names = ctx.remotes.value
    if (!editing.value) return remoteNameProblem(input.remote, names)
    const index = names.indexOf(input.remote)
    if (input.remote !== editTarget.value || index < 0) return '远端名称已变化，请刷新后重新选择远端。'
    if (remoteNameProblem(input.remote, names.filter((_, i) => i !== index))) return '远端名称或跟踪引用存在冲突，请先核对远端配置。'
    return ''
  }

  /** 只比较仓库归属、版本和工作台互斥状态，配置远端不依赖 HEAD 是否指向分支。 */
  function available() {
    return opened.value && ctx.active() && !!ctx.projectId() && !!openedRoot && ctx.repository.value?.root === openedRoot
      && !ctx.updating.value && !ctx.readingRemotes.value
      && (previewGit || (native && canAddGitRemote() && !!ctx.repository.value.writeToken?.trim()))
  }

  /** 二次确认时重新核对预检身份与实际名称，不能只依靠按钮上一次渲染的禁用状态。 */
  function matches(ticket: Confirmation, summary: AddRemoteSummary | EditRemoteSummary) {
    return available() && ticket.projectId === ctx.projectId() && ticket.revision === ctx.revision.value
      && ticket.expected === ctx.repository.value?.writeToken && summary.root === ctx.repository.value.root
      && editing.value === ('previousEndpoint' in summary) && summary.remote === input.remote && !nameProblem()
  }

  /** 缺少输入或有明显错误时禁用预览，但仍允许用户修改并立即看到提示。 */
  const canInspect = computed(() => phase.value === 'edit' && available() && !!input.remote && !!input.address
    && !nameError.value && !addressError.value)
  /** 仅已展示本轮摘要、仍持有令牌且环境允许写入时启用最终按钮。 */
  const canConfirm = computed(() => phase.value === 'review' && !!confirmation?.token && !!preview.value
    && canAddGitRemote() && matches(confirmation, preview.value))

  /** 撤回本次核对，保留可编辑输入；在途的预检也不再有权进入确认页。 */
  function edit(message = '') {
    ++sequence
    confirmation = null
    preview.value = null
    phase.value = 'edit'
    problem.value = message
  }

  /** 清理会话时不触发任何仓库操作，写入的最终结果由发起时的工作台负责。 */
  function reset(restore = false) {
    focusProject = restore && ctx.active() ? ctx.projectId() : ''
    opened.value = false
    openedRoot = ''
    edit()
    editTarget.value = undefined
    input.remote = input.address = ''
  }

  /** 无参时新增，传入名称时固定修改该远端。编辑只收集新地址，永远不查询或预填原始地址。 */
  function open(remote?: string) {
    if (opened.value || busy.value || !ctx.active() || ctx.updating.value || ctx.readingRemotes.value || !ctx.projectId() || !ctx.repository.value) return
    // 不把疑似地址、凭据或其他不受支持的名称带进只读名称框。
    if (remote !== undefined && remoteNameProblem(remote, [])) return
    focusProject = ''
    openedRoot = ctx.repository.value.root
    editTarget.value = remote
    input.remote = remote ?? (originTaken.value ? (previewGit ? 'mirror' : '') : 'origin')
    input.address = previewGit ? exampleAddress : ''
    opened.value = true
    if (!previewGit && !native) problem.value = addRemoteProblem('桌面应用', editing.value)
    else if (!available()) problem.value = '工作树状态不可用，请刷新仓库后再试。'
  }

  /** Esc、遮罩、关闭按钮和外部关闭入口都不能中断已交给工作台的写入。 */
  function close() {
    if (opened.value && !busy.value) reset(true)
  }

  /** 弹窗退出后最多恢复一次焦点，迟到的退出事件不得打断新弹窗或其他项目。 */
  function restoreFocus() {
    if (!opened.value && focusProject && focusProject === ctx.projectId() && ctx.active()) ctx.restoreFocus()
    focusProject = ''
  }

  /** 表单提交只发起只读预览，固定本轮版本，只有最新请求的完整响应可以进入核对页。 */
  async function inspect() {
    if (phase.value !== 'edit' || !available()) return
    problem.value = nameProblem() || remoteAddressProblem(input.address)
    if (problem.value) return
    /** 只捕获必要的身份字段，避免持有可被原地修改的仓库对象。 */
    const stamp = { projectId: ctx.projectId(), expected: ctx.repository.value!.writeToken, revision: ctx.revision.value }
    /** 请求发出前即锁定预览入口，防止连续回车启动两次检查。 */
    const current = ++sequence
    phase.value = 'checking'
    try {
      /** 两个入口只返回核对过的摘要和令牌。展示前单独取走令牌，不能从新增预览推断编辑目标。 */
      const inspectRemote = editing.value ? previewGitEditRemote : previewGitAddRemote
      const { token, ...summary } = await inspectRemote(stamp.projectId, {
        expected: stamp.expected, remote: input.remote, address: input.address,
      })
      if (current !== sequence) return
      /** 演示页没有令牌，核对摘要后仍不可能进入写入阶段。 */
      const ticket = { ...stamp, token }
      if (!matches(ticket, summary)) return edit('工作树或远端名称已变化，请重新预览。')
      confirmation = ticket
      preview.value = Object.freeze(summary)
      phase.value = 'review'
    } catch (error) {
      if (current === sequence) edit(addRemoteProblem(error, editing.value))
    }
  }

  /** 返回时只保留输入，必须重新检查并取得新令牌，不能沿用先前的确认。 */
  function back() {
    if (phase.value === 'review') edit()
  }

  /** 同步消费确认并锁定弹窗，两种操作都只通过同一工作台入口串行写入。 */
  async function confirm() {
    if (!canConfirm.value || !confirmation || !preview.value || !canAddGitRemote() || !matches(confirmation, preview.value)) return
    /** 保留用户确认的原始值，不从已刷新过的工作树或脱敏摘要反推地址。 */
    const request: AddRemoteRequest = { expected: confirmation.expected, token: confirmation.token, remote: input.remote, address: input.address }
    // 新增请求保留原有字段集合，修改地址必须已有对应的双端摘要。
    if (editing.value) request.edit = true
    /** 切换项目或卸载后，原请求完成不能关闭新弹窗或覆盖新输入。 */
    const current = ++sequence
    confirmation = null
    phase.value = 'writing'
    input.address = ''
    try {
      await ctx.addRemote(request)
      if (current === sequence) reset(true)
    } catch (error) {
      if (current === sequence) edit(addRemoteProblem(error, editing.value) + ' 不会自动重试。')
    }
  }

  /** 失焦、隐藏、刷新或其他写入会使未提交的预览失效，不影响已经明确确认的操作。 */
  function invalidate() {
    if (phase.value === 'checking' || phase.value === 'review') edit('窗口失焦或仓库状态已刷新，请重新预览后再确认。')
  }

  /** 页面转入后台时同步撤销核对，不能等下一次自动刷新才禁用按钮。 */
  function visibilityChanged() {
    if (document.hidden) invalidate()
  }

  // 仅打开的弹窗监听窗口事件，关闭和组件卸载时都要释放监听器。
  watch(opened, (visible, _, onCleanup) => {
    if (!visible || typeof window === 'undefined') return
    window.addEventListener?.('blur', invalidate)
    if (typeof document !== 'undefined') document.addEventListener('visibilitychange', visibilityChanged)
    onCleanup(() => {
      window.removeEventListener?.('blur', invalidate)
      if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', visibilityChanged)
    })
  }, { flush: 'sync' })
  // 即使在同一事件循环内修改输入后又还原，也必须重新核对，不能恢复旧令牌。
  watch(input, () => {
    if (phase.value === 'edit') problem.value = ''
    else if (!busy.value) edit()
  }, { flush: 'sync' })
  // 切仓或离开前台时直接丢弃旧项目的会话，旧写入回执不再进入此弹窗。
  watch([ctx.projectId, ctx.active], () => reset(), { flush: 'sync' })
  watch(() => ctx.repository.value?.root, root => {
    if (opened.value && root && root !== openedRoot) reset()
  }, { flush: 'sync' })
  // 工作台先撤下旧快照再设置读取标志。等这一轮变更结束后才判断仓库是否确实消失。
  watch([ctx.repository, ctx.updating, busy], () => {
    if (opened.value && !busy.value && !ctx.updating.value && !ctx.repository.value) reset()
  })
  // 仓库对象整体替换、令牌原地变化、引用重新读取和同名远端出现都必须同步失效。
  watch([
    ctx.revision, ctx.updating, ctx.readingRemotes, ctx.repository, () => ctx.repository.value?.writeToken,
    () => ctx.repository.value?.branch, () => ctx.repository.value?.headState, () => ctx.remotes.value.slice(),
  ], invalidate, { flush: 'sync' })
  if (getCurrentScope()) onScopeDispose(() => reset())

  return {
    opened, editing, phase, input, preview, problem, native, demo: previewGit, originTaken, nameError, addressError, readingRemotes: ctx.readingRemotes,
    busy, canInspect, canConfirm, open, close, restoreFocus, inspect, back, confirm,
  }
}
