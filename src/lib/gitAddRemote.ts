import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'

/** 仅用于当前弹窗的本机预检，保留用户的原始拼写，不能持久化到项目数据。 */
export interface AddRemoteInput {
  /** 工作台最后一次读取的工作树版本，与配置预检令牌分开核对。 */ expected: string
  /** 单级远端名称，编辑时必须与选中的已有名称完全一致。 */ remote: string
  /** 仓库地址或本机仓库绝对目录，仅允许用于输入与本次命令调用。 */ address: string
}

/** 用户独立确认后提交给工作台的写入参数，不能自行指定配置文件、获取规则或上游。 */
export interface AddRemoteRequest extends AddRemoteInput {
  /** 桌面端为本次地址、名称及仓库配置签发的预检令牌。 */ token: string
  /** 仅明确修改已有地址时为 true。原有新增调用不传该字段，标志不进入 IPC 载荷。 */ edit?: boolean
}

/** 新增和修改共用的安全摘要，原始地址与确认令牌都不属于展示数据。 */
interface RemoteSummary {
  /** 本次配置所属的工作树根目录，用于和工作台当前仓库比对。 */ root: string
  /** 桌面端已核对的单级远端名称。 */ remote: string
  /** 仅含协议与主机端口或文件仓库说明，不能出现账号及仓库路径。 */ endpoint: string
}

/** 新增时还需核对将创建的获取规则。 */
export interface AddRemoteSummary extends RemoteSummary {
  /** 只映射所有分支至新远端命名空间的完整规则，保存时不执行获取。 */ fetchSpec: string
}

/** 编辑时只替换地址，不创建或重写已有获取规则。 */
export interface EditRemoteSummary extends RemoteSummary {
  /** 原生端提供的旧地址摘要，前端不读取旧 URL，也不据此重建地址。 */ previousEndpoint: string
}

/** 本机只读预检的返回值；令牌只供控制器在下一次确认时消费。 */
export interface AddRemotePreview extends AddRemoteSummary {
  /** 浏览器样例固定为空，桌面端必须返回非空值。 */ token: string
}

/** 修改地址的预检结果，与新增预检分开，防止混用令牌及展示字段。 */
export interface EditRemotePreview extends EditRemoteSummary {
  /** 绑定本次修改与原配置的令牌，浏览器样例没有写入权限。 */ token: string
}

/** 示例地址只用于浏览器演示，不从项目、网址参数或历史输入推断真实目标。 */
export const exampleAddress = 'https://git.example.com/team/notebook.git'
/** 本机只允许盘符绝对目录或单斜杠开头的绝对目录，共享路径和设备路径不在此列。 */
const localDirectory = /^(?:[a-z]:[\\/]|\/(?!\/))/i
/** 与克隆共用的 SSH 简写语义。用户名必须明确且不能以选项符开头，只捕获用于摘要核对的主机。 */
const sshShorthand = /^[\w.+][\w.+-]*@([\w.-]+):(?!-)\/?[^/:%][^:%]*$/
/** 与现有仓库地址预检一致的常见访问令牌前缀，防止粘贴到用户名、主机或路径中。 */
const credential = /gh[pours]_|github_pat_|gl(?:pat|dt|rt)-|sk-proj-|xox[bp]-|(?:token|passw(?:or)?d|secret|api[_-]?key)=/i
/** 在输入和 IPC 两处复用的静态提示，不能插入地址、令牌或原生命令的诊断内容。 */
const unsafeAddress = '请移除 HTTP 账号、口令、访问令牌、查询参数和片段，仅 SSH 可带用户名。'
/** 输入不是支持的仓库地址时，列出可改用的形式，不代替用户猜测协议。 */
const invalidAddress = '请使用 HTTPS、HTTP、SSH、git@host:owner/repo.git 或本机仓库绝对目录。'
/** 本机检查未完成或上下文已失效时，必须取得新的预览，不能自动重试旧请求。 */
const changed = '工作树或远端配置已变化，请刷新后重新预览。'
/** 多地址、单独推送地址等情况不能按普通远端处理，也不能退回新增命令。 */
const complexRemote = '仅支持单一地址的普通远端，请检查是否有多个地址、独立推送地址或自定义规则。'
/** 唯一可识别的原生写后警告。其他非空回复统一转为静态指引，不能回显原文。 */
const verifySaved = '远端配置已写入，但无法确认实际生效结果，请刷新并核对配置，勿重复添加。'
/** 简写远端名会出现在 Git 引用路径中，排除状态指针和有特殊含义的配置名。 */
const reservedName = /^(?:HEAD|REFS|HEADS|TAGS|REMOTES|PUSHDEFAULT|DEFAULT|AUTO_MERGE|MERGE_AUTOSTASH|.*_HEAD)$/i
/** Windows 设备名即使附带扩展名也不能作为新建的跟踪引用目录。 */
const reservedDevice = /^(?:CON|PRN|AUX|NUL|COM\d|LPT\d)(?:\.|$)/i

/** 即使在有桌面桥接的窗口中误开演示网址，也不能将示例交给原生端。 */
export function canAddGitRemote(): boolean {
  return !previewGit && isTauri() && !(typeof window !== 'undefined'
    && new URLSearchParams(window.location?.search).has('previewGit'))
}

/** 名称在共享配置和引用目录中均须唯一，避免 Windows 上仅大小写不同的跟踪目录冲突。 */
export function remoteNameProblem(remote: string, remotes: readonly string[]): string {
  if (!remote.trim()) return '请填写新的远端名称。'
  if (!/^[\u3400-\u4dbf\u4e00-\u9fffa-zA-Z0-9_][\u3400-\u4dbf\u4e00-\u9fffa-zA-Z0-9_.-]*$/.test(remote)) {
    return '只允许单级名称，可用中英文、数字、点号、下划线和横线，不能以点号或横线开头。'
  }
  if (remote.includes('..') || /(?:\.|\.lock)$/i.test(remote)) return '名称不能包含连续点号，也不能以点号或 .lock 结尾。'
  if (!/[a-zA-Z0-9\u3400-\u4dbf\u4e00-\u9fff]/.test(remote) || reservedName.test(remote) || reservedDevice.test(remote)) {
    return '名称需含文字或数字，请避开 Git 和 Windows 保留名。'
  }
  if (new TextEncoder().encode(remote).length > 255) return '名称过长，请缩短为 255 个 UTF-8 字节以内。'
  if (credential.test(remote)) return '远端名称中不能包含访问令牌，请只填写名称。'
  /** 只比较名称，不允许通过大小写差异选中已有配置。 */
  const folded = remote.toLowerCase()
  if (remotes.some(name => name.toLowerCase() === folded)) {
    return '远端名称已存在，大小写不同也会冲突，请填写新名称。'
  }
  if (remotes.some(name => name.toLowerCase().startsWith(folded + '/'))) {
    return '该名称会与已有远端的跟踪引用重叠，请填写新名称。'
  }
  return ''
}

/** 拦截明显的输入错误。仅检查字符串，不解析本机路径、不联网，最终合法性由桌面端核对。 */
export function remoteAddressProblem(address: string): string {
  if (!address.trim()) return '请填写仓库地址。'
  if (address.trim() !== address || /[\p{Cc}\p{Cf}\u2028\u2029]/u.test(address)) return '请去掉地址首尾的空白和不可见字符。'
  if (address.includes('?') || credential.test(address)) return unsafeAddress
  if (localDirectory.test(address)) return ''
  if (/#|%3f|%23/i.test(address)) return unsafeAddress
  if (/[\s\\]/.test(address)) return invalidAddress
  if (sshShorthand.test(address)) return ''
  /** 先核对原始授权段，避免 URL 解析器在检查前去掉空账号或修改用户输入。 */
  const parts = address.match(/^(https?|ssh):\/\/([^/]+)\/[^/]/)
  if (!parts) return invalidAddress
  /** 只允许 SSH 使用普通用户名，多个 @、转义用户信息或口令分隔符均不能放行。 */
  const authority = parts[2]
  if (authority.includes('@') && (parts[1] !== 'ssh' || !/^[\w.+][\w.+-]*@[^@]+$/.test(authority))) return unsafeAddress
  return ''
}

/** 将原生拒绝和工作台互斥错误归为固定的操作建议，禁止把任意异常正文送进弹窗或工作台反馈。 */
export function addRemoteProblem(error: unknown, edit = false): string {
  /** 诊断可能含有敏感地址，只在本次调用栈内检查关键词。 */
  const reason = error instanceof Error ? error.message : typeof error === 'string' ? error : ''
  if (/桌面应用/.test(reason)) return edit ? '请在桌面应用中修改远端地址。' : '请在桌面应用中添加远端。'
  if (/已变化|已变更|已更改|发生变化|过期|失效|重新预览|预检令牌|令牌无效/.test(reason)) return changed
  if (/重写|改写|insteadOf|自定义传输/i.test(reason)) return '请先核对 Git 地址重写和自定义传输配置。'
  if (/本机仓库|绝对目录|共享路径|设备路径|目录联接|裸仓库/.test(reason)) return '请使用其他本机仓库的工作树根目录或裸仓库绝对目录，不能指向当前仓库。'
  if (/HTTP、HTTPS 或 SSH 仓库地址|地址、协议和主机/.test(reason)) return '请检查仓库地址、协议和主机，移除凭据、查询和片段。'
  if (edit) {
    // 编辑的名称固定。先识别配置冲突，避免将“相同名称”误判成新旧地址相同。
    if (/普通远端|多个地址|多地址|多个 URL|推送地址|pushurl|镜像/i.test(reason)) return complexRemote
    if (/不存在|未配置|已删除|名称|远端名/.test(reason)) return changed
    if (/地址.*(?:相同|未改变|未变化|没有变化|无需修改)/.test(reason)) return '新地址与当前地址相同，无需修改。'
  }
  if (/同名|重名|大小写|名称.*占用|已存在|已配置|already exists/i.test(reason)) return edit ? changed : '远端名称已存在，请填写新名称，已有地址不会被覆盖。'
  if (/占用|锁定|配置锁|正在更新|忙碌|config\.lock/i.test(reason)) return '配置正在被占用，请等待其他 Git 操作结束后重新检查。'
  if (/权限|只读|拒绝访问|permission denied/i.test(reason)) return '请检查仓库共享配置文件的读写权限。'
  if (/引用|映射|获取规则|refspec/i.test(reason)) return edit ? complexRemote : '跟踪引用或获取规则存在冲突，请核对仓库配置并更换名称。'
  if (/名称|远端名/.test(reason)) return '请换用符合规则的新远端名称。'
  if (/账号|口令|密码|凭据|访问令牌|查询|片段/.test(reason)) return unsafeAddress
  if (/地址|协议/.test(reason)) return '请检查仓库地址、协议和主机，移除凭据、查询和片段。'
  return '无法确认远端配置，请刷新「远端与上游」并核对仓库配置。'
}

/** 新增和编辑共用相同输入边界，不允许缺少工作树版本或绕过地址校验直接发起写入。 */
function checkInput(projectId: string, { expected, remote, address }: AddRemoteInput, edit = false) {
  if (!canAddGitRemote()) throw new Error(addRemoteProblem('桌面应用', edit))
  if (!projectId.trim() || !expected?.trim()) throw new Error(changed)
  /** 这里没有工作台的远端列表，重名由控制器和桌面端分别检查。 */
  const problem = remoteNameProblem(remote, []) || remoteAddressProblem(address)
  if (problem) throw new Error(problem)
}

/** 只认可标准的全分支映射，禁止预览其他远端、标签或本地分支的引用范围。 */
function fetchSpecFor(remote: string): string {
  return '+refs/heads/*:refs/remotes/' + remote + '/*'
}

/** 旧地址仅有摘要可供核对。只接受固定的文件说明或协议与主机端口，拒绝原始地址、账号和路径。 */
function safeEndpoint(endpoint: string, local?: boolean): boolean {
  if (typeof endpoint !== 'string') return false
  if (/^(?:本机|本地)?文件(?:仓库|协议)(?:（路径已隐藏）)?$/.test(endpoint)) return local !== false
  return local !== true && /^(?:HTTPS?|SSH) · (?:[\w.-]+|\[[a-fA-F0-9:._]+\])(?::\d+)?$/.test(endpoint) && !credential.test(endpoint)
}

/** 新地址还必须和用户输入的协议、主机端口或本机目录类型一致，避免以其他目标的摘要诱导确认。 */
function matchesEndpoint(address: string, endpoint: string): boolean {
  /** 本机地址不应出现在任何摘要中，仅核对其类型。 */
  const local = localDirectory.test(address)
  if (!safeEndpoint(endpoint, local)) return false
  if (local) return true
  /** SSH 简写没有协议前缀，主机之后的冒号分隔仓库路径。 */
  const host = address.match(sshShorthand)?.[1]
  if (host) return endpoint === 'SSH · ' + host
  /** 仅在内存中核对协议和主机，绝不使用 URL 规范化结果替换请求中的原值。 */
  const url = new URL(address)
  return endpoint === url.protocol.slice(0, -1).toUpperCase() + ' · ' + url.host
}

/** 仅检查本地配置。演示页使用固定工作树和样例，不回显调用者提供的名称、地址或令牌。 */
export async function previewGitAddRemote(projectId: string, input: AddRemoteInput): Promise<AddRemotePreview> {
  if (previewGit) {
    /** 演示的无远端场景默认使用 origin，其他场景使用未占用的固定名称。 */
    const { root, remotes } = (await import('./gitPreview')).previewTracking()
    /** 与演示表单相同的固定名称，不接受用户参数覆盖。 */
    const remote = remotes.includes('origin') ? 'mirror' : 'origin'
    return { root, remote, endpoint: 'HTTPS · git.example.com', fetchSpec: fetchSpecFor(remote), token: '' }
  }
  checkInput(projectId, input)
  /** 逐项构造载荷，禁止透传额外的项目、配置键或获取选项。 */
  const { expected, remote, address } = input
  try {
    /** 只有核实过的摘要字段和一次性令牌可离开 IPC 边界。 */
    const view = await invoke<AddRemotePreview>('git_add_remote_preview', { projectId, expected, remote, address })
    if (!view.root?.trim() || view.remote !== remote || !view.token?.trim()
      || view.fetchSpec !== fetchSpecFor(remote) || !matchesEndpoint(address, view.endpoint)) throw new Error(changed)
    return { root: view.root, remote, endpoint: view.endpoint, fetchSpec: view.fetchSpec, token: view.token }
  } catch (error) {
    throw new Error(addRemoteProblem(error))
  }
}

/** 离线核对原配置和新地址。只选取已验证字段，避免将原生端附带的地址或诊断带进弹窗。 */
export async function previewGitEditRemote(projectId: string, input: AddRemoteInput): Promise<EditRemotePreview> {
  if (previewGit) {
    /** 演示只允许编辑固定清单里的样例，旧摘要与获取预览一致，新摘要不使用调用者传入的地址。 */
    const { previewTracking, previewFetch } = await import('./gitPreview')
    const { root, remotes } = previewTracking()
    const remote = remotes.find(name => name === input.remote)
    if (!remote) throw new Error(changed)
    return { root, remote, previousEndpoint: previewFetch(remote).endpoint, endpoint: 'HTTPS · git.example.com', token: '' }
  }
  checkInput(projectId, input, true)
  /** 只把固定名称、用户输入的新地址和预检身份交给桌面端，绝不传入旧地址或推送选项。 */
  const { expected, remote, address } = input
  try {
    const view = await invoke<EditRemotePreview>('git_preview_edit_remote', { projectId, expected, remote, address })
    if (!view.root?.trim() || view.remote !== remote || !view.token?.trim()
      || !safeEndpoint(view.previousEndpoint) || !matchesEndpoint(address, view.endpoint)) throw new Error(changed)
    return { root: view.root, remote, previousEndpoint: view.previousEndpoint, endpoint: view.endpoint, token: view.token }
  } catch (error) {
    throw new Error(addRemoteProblem(error, true))
  }
}

/** 工作台串行提交已确认的新增或编辑。命令完成后不联网、不设置上游，拒绝时也不重发。 */
export async function addGitRemote(projectId: string, request: AddRemoteRequest): Promise<string | null> {
  /** 只有明确标为编辑的请求才可替换地址，错误类型不能意外降级为新增。 */
  const { edit = false } = request
  if (typeof edit !== 'boolean') throw new Error(changed)
  checkInput(projectId, request, edit)
  /** 预检后只允许原样交回这四项，不接受页面传入的配置路径或自定义规则。 */
  const { expected, remote, address, token } = request
  if (!token?.trim()) throw new Error(changed)
  try {
    /** 写入后的核对提示可能被工作台显示，不向工作台透传含路径、凭据或令牌的诊断。 */
    const warning = await invoke<string | null>(edit ? 'git_edit_remote' : 'git_add_remote', { projectId, expected, remote, address, token })
    if (warning === null) return null
    if (edit) return '请刷新「远端与上游」核对地址修改结果，避免重复保存。'
    return warning === verifySaved ? verifySaved : '请刷新「远端与上游」核对添加结果，避免重复添加。'
  } catch (error) {
    throw new Error(addRemoteProblem(error, edit))
  }
}
