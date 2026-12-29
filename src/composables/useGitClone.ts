import { computed, reactive, ref, shallowRef } from 'vue'
import { chooseDirectory, cloneBlocked, cloneProject, native } from './useWorkspace'
import {
  cancelGitClone, cloneExample, cloneGitRepository, previewGitClone,
  type CloneInput, type ClonePreview, type CloneResult,
} from '@/lib/gitClone'

/** 编辑、选目录和预检都没有写入。确认后排队、运行、等待取消结果期间均禁止关闭。 */
type ClonePhase = 'edit' | 'choosing' | 'checking' | 'review' | 'waiting' | 'running' | 'cancelling' | 'done' | 'closed'

/** 仅拦截明显的输入错误，路径解析、目录存在性与名称推断都由本机预检负责。 */
function inputProblem({ address, parent, folder }: CloneInput): string {
  if (!address.trim()) return '请填写仓库地址。'
  if (!parent.trim()) return '请选择或填写父目录。'
  if (/^https?:\/\/[^/]*@/i.test(address.trim()) || /^ssh:\/\/[^/]*:[^/]*@/i.test(address.trim())) {
    return '请移除地址中的密码或访问令牌，使用不含凭据的仓库地址。'
  }
  if (folder && (!folder.trim() || /^[.]{1,2}$/.test(folder.trim()) || /[/\\]/.test(folder))) {
    return '文件夹名只能填写一级目录名称，也可以留空。'
  }
  return ''
}

/** 只根据错误类别选择固定文案。Tauri 异常、命令行参数和原始地址均不能直接展示。 */
function cloneProblem(error: unknown, checking: boolean): string {
  /** 原始异常仅在这个函数内匹配关键词，不写入响应式状态。 */
  const reason = typeof error === 'string' ? error : error instanceof Error ? error.message : ''
  if (/超时|timed? ?out/i.test(reason)) return '克隆操作超时，请先核对目标目录。不会自动重试。'
  if (/取消|中止/.test(reason)) return '克隆已取消，请先核对目标目录。不会自动重试。'
  if (/扫描|导入/.test(reason)) return '请等待项目扫描或配置导入结束后，再预览克隆。'
  // 先识别具体问题。认证和权限提示自身也会提到“凭据”或“地址”，不能误报为输入格式错误。
  if (/认证|身份验证|授权/.test(reason)) return '仓库认证失败，请检查访问权限和本机 Git 凭据。'
  if (/无法连接远端/.test(reason)) return '无法连接远端，请检查网络、代理和证书设置。'
  if (/已变化|已变动|已更改|过期/.test(reason)) return '克隆条件已变化，请核对输入和 Git 设置后重新预览。'
  // 只显示固定键名，避免把意外输入的换行值或本机配置文件路径带到对话框。
  if (/core\.(autocrlf|eol) 换行设置/.test(reason)) return '请核对本机 Git 的 core.autocrlf 和 core.eol 换行设置。'
  if (/占用|目标(?:路径|目录)?已存在|覆盖|非空/.test(reason)) return '目标目录已存在，请更换父目录或文件夹名。'
  if (/已经登记/.test(reason)) return '目标目录已在项目清单中，请核对原项目或选择其他名称。'
  if (/管理目录|来源仓库之外/.test(reason)) return '请在来源仓库和 Git 管理目录之外选择父目录。'
  if (/工作树的根目录|本机仓库目录/.test(reason)) return '请填写本机 Git 工作树的根目录或裸仓库目录，不能使用共享路径或链接。'
  if (/重写|全局 origin/.test(reason)) return '本机 Git 配置可能改变仓库地址，请先核对 origin 和地址重写设置。'
  if (/本机 Git 配置|未安装/.test(reason)) return '请检查 Git 是否已安装，以及本机 Git 配置是否允许此协议。'
  if (/默认分支|克隆结果不完整/.test(reason)) return '未能完整检出仓库。请核对默认分支、仓库访问权限和可用磁盘空间。'
  if (/访问权限|目录权限/.test(reason)) return '无法访问仓库或保存文件，请检查仓库与目标目录的访问权限。'
  if (/共享路径|设备路径|链接|本机绝对目录|无法打开克隆目录/.test(reason)) return '请使用已有的本机绝对目录，不能使用共享、设备路径或目录链接。'
  if (/父目录/.test(reason)) return '请检查父目录是否存在且可写，或重新选择目录。'
  if (/文件夹名|目录名/.test(reason)) return '请填写有效的单级文件夹名，再预览克隆。'
  if (/地址|协议|凭据|密码/.test(reason)) return '请检查仓库地址和协议，移除地址中的凭据。'
  if (/预览|令牌|已变化/.test(reason)) return '克隆条件已变化，请核对输入并重新预览。'
  return checking ? '本机检查未通过，请核对仓库地址和目标目录。' : '克隆未完成，请检查仓库访问权限和目标目录。不会自动重试。'
}

/** 一次弹窗独占一份草稿和一次性确认信息，关闭即清空，不进入工作区配置或浏览器存储。 */
export function useGitClone() {
  /** 表单保持用户填写的原始值，浏览器的示例只供阅读。 */
  const input = reactive<CloneInput>(native ? { address: '', parent: '', folder: '' } : { ...cloneExample })
  /** 以当前阶段约束所有操作，防止双击、回车或迟到的响应越过二次确认。 */
  const phase = ref<ClonePhase>('edit')
  /** 仅用于展示本机预检确定的实际目标，不用于覆盖原表单。 */
  const preview = shallowRef<ClonePreview | null>(null)
  /** 已落盘的最终结果，未入库时也必须停在完成页。 */
  const result = shallowRef<CloneResult | null>(null)
  /** 可以在当前步骤内修正的中文提示。 */
  const problem = ref('')
  /** 等待原生命令结束期间的取消申请反馈。 */
  const cancellation = ref('')
  /** 只有预检成功时才保存这一份独立副本，确认一次即消费。 */
  let original: CloneInput | null = null
  /** 只在当前队列任务真正启动后持有，避免向尚未注册的任务申请取消。 */
  let operationId = ''
  /** 排队同样属于用户已经确认的操作，不能隐藏仍可能落盘的任务。 */
  const busy = computed(() => ['waiting', 'running', 'cancelling'].includes(phase.value))
  /** 以单独的只读计算结果限制浏览器、过期令牌和扫描期间的确认按钮。 */
  const canConfirm = computed(() => native && phase.value === 'review' && !!preview.value?.token && !cloneBlocked.value)

  /** 取消选择时保留已有父目录，选择器异常时仍允许手动输入。 */
  async function chooseParent() {
    if (!native || phase.value !== 'edit') return
    phase.value = 'choosing'
    try {
      /** 取消选择会返回空值，不应覆盖已有的手动输入。 */
      const path = await chooseDirectory('选择克隆父目录')
      if (path && !closed()) { input.parent = path; problem.value = '' }
    } catch {
      if (!closed()) problem.value = '无法打开目录选择器，请手动填写父目录。'
    } finally {
      if (!closed()) phase.value = 'edit'
    }
  }

  /** 只发起一次本机预览。弹窗已关闭时不再接收迟到的预检结果。 */
  async function inspect() {
    if (phase.value !== 'edit') return
    problem.value = inputProblem(input)
    if (problem.value) return
    /** 与可编辑表单解绑，确保异步检查和确认使用完全相同的三个字符串。 */
    const request = { ...input }
    phase.value = 'checking'
    try {
      /** 由本机决定实际目标；浏览器只返回无令牌示例。 */
      const checked = await previewGitClone(request)
      if (closed()) return
      if (native && !checked.token) throw new Error('预览令牌无效')
      original = request
      preview.value = checked
      phase.value = 'review'
    } catch (error) {
      if (closed()) return
      problem.value = cloneProblem(error, true)
      phase.value = 'edit'
    }
  }

  /** 返回修改即撤销这次确认，必须重新预览才能再次提交。 */
  function back() {
    if (phase.value !== 'review') return
    original = null
    preview.value = null
    phase.value = 'edit'
  }

  /** 在工作区队列中启动克隆。无论成功、取消还是超时，都不会重用已消费的确认。 */
  async function confirm() {
    if (!canConfirm.value || !original || !preview.value) return
    /** 本次确认独占的原始输入，故意保留空目录名和未规范化的路径拼写。 */
    const request = original
    /** 与原始输入配对的预检令牌，不能从后续预览中重新读取。 */
    const token = preview.value.token
    original = null
    phase.value = 'waiting'
    try {
      result.value = await cloneProject(() => {
        if (phase.value === 'cancelling') throw new Error('排队期间已取消')
        operationId = crypto.randomUUID()
        phase.value = 'running'
        return cloneGitRepository({ ...request, token, operationId })
      })
      clearInput()
      phase.value = 'done'
    } catch (error) {
      problem.value = cloneProblem(error, false)
      phase.value = 'edit'
    } finally {
      preview.value = null
      operationId = ''
      cancellation.value = ''
    }
  }

  /** 排队期间可就地取消。已启动时以克隆命令的最终返回为准，迟到的取消回执不能污染下一次任务。 */
  async function cancel() {
    if (phase.value !== 'waiting' && phase.value !== 'running') return
    phase.value = 'cancelling'
    cancellation.value = '正在申请取消…'
    /** 保持当前请求的标识，以便丢弃操作结束后才返回的取消回执。 */
    const id = operationId
    if (!id) return
    try {
      /** 受理只表示已发送停止信号，不能替代克隆命令的最终结果。 */
      const accepted = await cancelGitClone(id)
      if (operationId !== id) return
      cancellation.value = accepted ? '已申请取消，正在等待克隆结果…' : '未能取消，正在等待克隆结果…'
    } catch {
      if (operationId === id) cancellation.value = '取消请求未送达，正在等待克隆结果…'
    }
  }

  /** 选择器和本机预览都可能在关闭弹窗之后返回。 */
  function closed() { return phase.value === 'closed' }

  /** 主动清除敏感输入，避免关闭后仍被尚未结束的异步操作引用。 */
  function clearInput() { input.address = ''; input.parent = ''; input.folder = '' }

  /** 弹窗所有关闭途径统一检查写入状态，并释放已保存的预览、结果和提示。 */
  function close() {
    if (busy.value || closed()) return false
    phase.value = 'closed'
    clearInput()
    original = null
    preview.value = null
    result.value = null
    problem.value = ''
    return true
  }

  return { input, phase, preview, result, problem, cancellation, busy, canConfirm, chooseParent, inspect, back, confirm, cancel, close }
}
