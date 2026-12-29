import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'

/** 普通目录、已有仓库以及各类不可写状态。只有 plain 允许进入初始化确认。 */
export interface GitDirectory {
  /** 桌面端按实际目录和 Git 识别结果给出的分类。 */ kind: 'plain' | 'repository' | 'bare' | 'missingGit' | 'unavailable' | 'blocked'
  /** 原生端确认的项目目录，仅供展示，不作为命令参数传回。 */ path: string
  /** 本机建议的初始分支，允许用户在确认前修改。 */ defaultBranch: string
  /** 存在同名文件、目录或链接时关闭模板选择。 */ hasIgnore: boolean
  /** 与本次预览绑定的校验值，不能由前端重新生成。 */ token: string
  /** 无法安全初始化时的具体原因及恢复建议。 */ message: string
}

/** 用户在预览后确认的三个值，不含任意路径、模板文本或命令行。 */
export interface InitRequest {
  /** 进入确认页时的目录令牌。 */ expected: string
  /** 用户确认的初始分支原文。 */ branch: string
  /** 内置模板标识，不创建时显式传 null。 */ template: string | null
}

/** Git 配置的作用范围。两个字段可以来自不同配置文件。 */
export type IdentityScope = 'local' | 'global' | 'system' | 'worktree' | 'command' | 'none'

/** 桌面端读取的仓库提交身份，缺失的字段用空字符串表示。 */
export interface GitIdentity {
  /** 当前工作树的实际根目录，用于防止配置表单套用到另一仓库。 */ root: string
  /** 当前生效的 user.name。 */ name: string
  /** 当前生效的 user.email。 */ email: string
  /** 姓名来自哪个配置范围。 */ nameScope: IdentityScope
  /** 邮箱来自哪个配置范围。 */ emailScope: IdentityScope
  /** 初始配置版本，和工作树的 writeToken 分开管理。 */ token: string
  /** 检测到更高优先级或特殊配置时的提示。 */ warning: string | null
}

/** 只能写入当前仓库的两项身份配置，后端重新核对范围和版本。 */
export interface IdentityRequest {
  /** 开始编辑时读取的配置版本。 */ expected: string
  /** 用户确认的姓名。 */ name: string
  /** 用户确认的邮箱。 */ email: string
}

/** 只在常规状态读取失败时补充诊断，已有工作树的打开路径不额外启动 Git。 */
export async function inspectGitDirectory(projectId: string): Promise<GitDirectory | null> {
  if (typeof window === 'undefined') return null
  if (previewGit) return (await import('./gitPreview')).previewDirectory()
  if (!isTauri()) return null
  return invoke('git_init_preview', { projectId })
}

/** 以已保存项目为入口初始化仓库。返回非空说明表示已初始化但有后续事项需用户处理。 */
export async function initializeGit(projectId: string, request: InitRequest): Promise<string | null> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中初始化仓库。')
  const { expected, branch, template } = request
  return invoke('git_initialize', { projectId, expected, branch, template })
}

/** 按需读取已有仓库的提交身份，浏览器演示只提供虚构的示例配置。 */
export async function loadGitIdentity(projectId: string): Promise<GitIdentity> {
  if (previewGit) return (await import('./gitPreview')).previewIdentity()
  if (!isTauri()) throw new Error('请在桌面应用中读取 Git 提交身份。')
  return invoke('git_identity', { projectId })
}

/** 姓名与邮箱作为一次仓库级变更交给桌面端，禁止通过预览环境写入。 */
export async function saveGitIdentity(projectId: string, request: IdentityRequest): Promise<GitIdentity> {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中保存 Git 提交身份。')
  const { expected, name, email } = request
  return invoke('git_save_identity', { projectId, expected, name, email })
}
