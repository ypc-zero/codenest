import { invoke, isTauri } from '@tauri-apps/api/core'
import { previewGit } from './git'

/** 用户核对后交给工作台的关联请求。只允许修改当前工作树所检出分支的本机跟踪配置。 */
export interface LinkRequest {
  /** 读取候选时的工作树版本，确认时不得换成刷新后的版本。 */ expected: string
  /** 用户在本次关联流程中选定的已配置远端名称，不接受仓库地址。 */ remote: string
  /** 本机已有的远端分支短名，保留斜杠、大小写和中文。 */ remoteBranch: string
  /** 原生预览绑定的配置及两端提交版本，只能用于这一次确认。 */ token: string
}

/** 只读预览中的完整跟踪关系，提交数量均以当前本地分支为视角。 */
export interface LinkPreview {
  /** 本次检查的工作树根目录。 */ root: string
  /** 当前检出的本地分支短名。 */ branch: string
  /** 该跟踪引用所属的远端名。 */ remote: string
  /** 所选远端上的分支短名，可以与本地分支不同名。 */ remoteBranch: string
  /** 拟设置的上游，必须等于远端名、斜杠和远端分支短名的拼接。 */ upstream: string
  /** 本地 HEAD 的完整提交编号。 */ head: string
  /** 本机记录的远端跟踪分支的完整提交编号。 */ target: string
  /** 仅本地分支可达的提交数。 */ ahead: number
  /** 仅拟设上游可达的提交数。 */ behind: number
  /** 桌面端用于复核的令牌，浏览器演示始终留空。 */ token: string
}

/** 仅复用无上游的发布演示场景。其他开发页面和正式浏览器均无关联能力。 */
export const previewLink = previewGit && new URLSearchParams(window.location.search).get('setup') === 'publish'

/** 远端和分支短名均可带层级，但不能是本地占位符、地址、选项或完整引用。原生端仍须核对真实映射。 */
export function isLinkName(name: unknown): name is string {
  return typeof name === 'string' && !/^(?:-|refs\/)/i.test(name) && !/[\s\p{Cc}~^:?*\[\\]/u.test(name)
    && !/[\u00ad\u061c\u200b-\u200f\u2028-\u202e\u2060-\u206f\ufeff]/u.test(name)
    && !name.includes('..') && !name.includes('@{') && !name.endsWith('.')
    && name.split('/').every(part => !!part && !part.startsWith('.') && !part.endsWith('.lock'))
}

/** 仅桌面允许访问本机仓库。即使演示期间容器标记改变，也不能把演示数据交给原生命令。 */
function requireDesktop(projectId: string, expected: string, remote: string) {
  if (previewGit || !isTauri()) throw new Error('请在桌面应用中关联已有上游。')
  if (!projectId.trim() || !expected.trim() || !isLinkName(remote)) throw new Error('项目、工作树版本或远端无效，请重新选择。')
}

/** 即使直接调用 IPC 封装，也不接受任意引用或指向默认分支的 HEAD 别名。 */
function requireBranch(name: string) {
  if (!isLinkName(name) || name.toUpperCase() === 'HEAD') throw new Error('请先选择有效的远端分支。')
}

/** 独立构造本机已有的跟踪分支，不依赖发布或获取的选择，也不生成写入令牌。 */
function sampleBranches(remote: string) {
  if (remote === 'origin') return ['main', 'feature/测试', 'release/stable']
  if (remote === 'backup') return ['main', 'release/归档']
  throw new Error('当前演示远端不可用。')
}

/** 仅列出指定远端已有的本地跟踪引用。没有候选时原样返回空数组，不代替用户执行获取。 */
export async function loadGitUpstreamChoices(projectId: string, expected: string, remote: string): Promise<string[]> {
  if (previewLink) return sampleBranches(remote)
  requireDesktop(projectId, expected, remote)
  return invoke('git_upstream_choices', { projectId, expected, remote })
}

/** 比较选定的本地记录。演示复用历史页的真实样例编号，以两个父提交展示不同的领先数。 */
export async function previewGitUpstream(projectId: string, expected: string, remote: string, remoteBranch: string): Promise<LinkPreview> {
  if (previewLink) {
    /** 只能查看本轮候选中的分支，示例提交按当前分支、主题调整、根提交排列。 */
    const index = sampleBranches(remote).indexOf(remoteBranch)
    if (index < 0) throw new Error('当前演示分支不可用。')
    /** 只在显式开发预览中加载样例，不引入任何传输操作。 */
    const { repository, commits } = await import('./gitPreview')
    return {
      root: repository.root, branch: repository.branch, remote, remoteBranch, upstream: remote + '/' + remoteBranch,
      head: commits[0].oid, target: commits[index].oid, ahead: index, behind: 0, token: '',
    }
  }
  requireDesktop(projectId, expected, remote)
  requireBranch(remoteBranch)
  return invoke('git_upstream_preview', { projectId, expected, remote, remoteBranch })
}

/** 唯一写入口。只传已核对的四项参数，返回的非空提示交由工作台原样呈现。 */
export async function linkGitUpstream(projectId: string, { expected, remote, remoteBranch, token }: LinkRequest): Promise<string | null> {
  requireDesktop(projectId, expected, remote)
  requireBranch(remoteBranch)
  if (!token.trim()) throw new Error('关联预览不完整，请重新选择远端分支。')
  return invoke('git_link_upstream', { projectId, expected, remote, remoteBranch, token })
}
