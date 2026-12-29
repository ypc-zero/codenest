import { invoke, isTauri } from '@tauri-apps/api/core'
import type { Snapshot } from './types'

/** 预览时的原始输入。确认时逐项原样送回，不能用规范化路径或建议名称替换。 */
export interface CloneInput {
  /** HTTPS、HTTP、SSH、Git 简写地址或本机仓库的绝对路径，仅在当前弹窗内使用。 */ address: string
  /** 用户选取或填写的已有父目录。 */ parent: string
  /** 可选的单级目录名，空串表示由桌面端根据仓库地址推断。 */ folder: string
}

/** 本机检查结果。只有来源摘要和实际落盘位置用于展示，令牌不应出现在页面上。 */
export interface ClonePreview {
  /** 已脱敏的来源，例如协议与主机名，不含原始仓库地址。 */ endpoint: string
  /** 桌面端解析后确认的父目录。 */ parent: string
  /** 显式指定或由桌面端推断的最终目录名。 */ folder: string
  /** 本次要新建的完整绝对路径。 */ target: string
  /** 绑定原始输入与本机检查结果的确认令牌。 */ token: string
}

/** 二次确认后才能发出的单次克隆请求。 */
export interface CloneRequest extends CloneInput {
  /** 本次预览返回的令牌，返回编辑或执行结束后即丢弃。 */ token: string
  /** 每次确认独立生成的 UUID，项目尚未入库时用它申请取消。 */ operationId: string
}

/** 原生命令成功返回即表示已经落盘，清单写入失败也不得再次发起克隆。 */
export interface CloneResult {
  /** 真实的落盘路径，允许在清单写入失败时手动添加。 */ target: string
  /** 原生端调用添加逻辑后的结果，空值表示仓库已保留但未加入清单。 */
  added: {
    /** 添加后完整的工作区快照，只能按工作区写入队列的顺序应用。 */ snapshot: Snapshot
    /** 新建或已存在记录的稳定标识，供列表定位和打开 Git 工作台使用。 */ projectId: string
    /** 是否创建了新记录，已有记录仍然可以定位。 */ created: boolean
  } | null
  /** 落盘成功后桌面端给出的中文说明，与克隆失败分开呈现。 */ warning: string | null
}

/** 浏览器始终使用同一组只读示例，不读取网址参数、历史输入或用户的本机路径。 */
export const cloneExample: Readonly<CloneInput> = {
  address: 'https://git.example.com/team/notebook.git', parent: 'D:\\Code', folder: '',
}

/** 只向本机请求预检。普通浏览器和 Git 演示页均直接返回固定样例，不签发有效令牌。 */
export async function previewGitClone({ address, parent, folder }: CloneInput): Promise<ClonePreview> {
  if (!isTauri()) return {
    endpoint: 'HTTPS · git.example.com', parent: cloneExample.parent, folder: 'notebook',
    target: 'D:\\Code\\notebook', token: '',
  }
  return invoke('git_clone_preview', { address, parent, folder })
}

/** 只传递预览时的三个原值和本次确认标识，目标路径由桌面端复核并决定。 */
export async function cloneGitRepository({ address, parent, folder, token, operationId }: CloneRequest): Promise<CloneResult> {
  if (!isTauri()) throw new Error('请在桌面应用中克隆仓库。')
  if (!token || !operationId) throw new Error('缺少确认信息，请重新预览。')
  return invoke('git_clone_repository', { address, parent, folder, token, operationId })
}

/** 取消只递交申请，不经过清单队列，也不据此判断最终是否落盘。 */
export async function cancelGitClone(operationId: string): Promise<boolean> {
  if (!isTauri()) throw new Error('请在桌面应用中取消克隆。')
  if (!operationId) throw new Error('缺少克隆任务标识。')
  return invoke('git_cancel_clone', { operationId })
}
