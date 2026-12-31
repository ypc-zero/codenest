import { computed, ref, shallowRef, watch } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { GitDiff, GitRepository } from '@/lib/git'

/** 两侧按实际合并顺序绑定，缺失的一侧代表删除。 */
export type Side = 'ours' | 'theirs'
/** 可信状态由原生端检查索引与磁盘后提供，不根据前端补丁猜测。 */
export interface MergeFile {
  /** 工作树相对路径，保留原始大小写。 */ path: string
  /** 标记未清、正文待暂存、需人工确认或已暂存。 */ state: 'markers' | 'ready' | 'manual' | 'staged'
  /** 原生端识别出的标记数。 */ markers: number
  /** 当前侧是否存在文件。 */ ours: boolean
  /** 合入侧是否存在文件。 */ theirs: boolean
  /** 是否可安全提供整文件操作。 */ selectable: boolean
  /** 无法可靠判断时的说明。 */ note: string | null
}
/** 本轮合并的两个固定提交。 */
interface Parents {
  /** 当前提交。 */ head: string
  /** 待合入提交。 */ target: string
}
/** 只读现场，包括已由其他工具暂存的路径。 */
export interface MergeFlow extends Parents {
  /** 绑定本轮文件内容、索引与双方身份。 */ token: string
  /** 当前侧名称。 */ ours: string
  /** 合入侧名称。 */ theirs: string
  /** 全部待核对路径。 */ files: MergeFile[]
  /** 禁止继续的原因，仍可独立核对中止。 */ blocked: string | null
}
/** 只发送当次确认所依据的选择，不从界面文字反推操作。 */
interface MergeRequest {
  /** 仓库快照版本。 */ expected: string
  /** 文件现场版本。 */ token: string
  /** 仅包含明确选择过的路径和侧别。 */ choices: { path: string; side: Side }[]
}
/** 两种确认共用的原生回执字段。 */
interface Receipt extends Parents {
  /** 仅供本次确认消费。 */ ticket: string
  /** 原件保护位置。 */ backup: string
}
/** 最终提交范围，包含自动合入和原有暂存结果。 */
interface Review extends Receipt {
  /** 预计提交树。 */ tree: string
  /** 逐路径操作说明与实际补丁。 */ files: { path: string; action: string; diff: GitDiff }[]
  /** 即将提交的说明。 */ message: string
}
/** 中止可能覆盖的路径独立列出，不能复用继续合并票据。 */
interface AbortReview extends Receipt {
  /** 需要保护的文件。 */ files: string[]
}
/** 以对象身份绑定核对与确认，切换模式或重新读取即失效。 */
export type Confirmation =
  | { kind: 'continue'; review: Review; request: MergeRequest }
  | { kind: 'abort'; review: AbortReview; expected: string }

/** 一次写入交由工作台统一加锁、读回、广播和保留错误回执。 */
export type MergeWriter = (repo: GitRepository, abort: boolean, run: () => Promise<string>) => Promise<boolean>

/** 保留与删除必须同时标出对应分支，避免用户误把缺失的一侧当作空文件。 */
export function sideLabel(flow: MergeFlow, file: MergeFile, side: Side) {
  const action = file[side] ? (file.ours && file.theirs ? '采用整份文件' : '保留文件') : '删除文件'
  return action + ' · ' + (side === 'ours' ? '当前侧 ' : '合入侧 ') + flow[side]
}

/** 用于已挂载的普通合并面板。上下文为空时立即关闭写入口，后台读取不得覆盖新仓库。 */
export function useGitMergeFlow(context: () => { projectId: string; repo: GitRepository } | null,
  synchronize: () => Promise<void>, write: MergeWriter) {
  /** 快照变更时整体替换，不修改原生返回的文件。 */
  const flow = shallowRef<MergeFlow>()
  /** 仅在同一现场的刷新间保留整文件选择。 */
  const choices = ref(new Map<string, Side>())
  /** 继续和中止共用一个互斥的确认页。 */
  const confirmation = shallowRef<Confirmation>()
  /** 当前请求的序号，取消和刷新均递增。 */
  let generation = 0
  /** 请求中的阶段，用于锁定文件操作。 */
  const busy = ref(false)
  /** 包括过期与失败后的恢复提示。 */
  const warning = ref('')
  /** 前一次读取的完整绑定，用于判断选择能否沿用。 */
  let binding = ''

  /** 撤销未消费的回执，保留当前现场与选择。 */
  function cancel() {
    generation++
    confirmation.value = undefined
    busy.value = false
  }

  /** 工作台在窗口激活、切仓及手动刷新时先使旧仓库失效，再发布新快照。 */
  watch(context, async (current, _, onCleanup) => {
    const stale = !!confirmation.value
    cancel()
    flow.value = undefined
    if (stale) warning.value = '仓库已刷新，请重新核对后确认。'
    if (!current) return
    const { projectId, repo } = current
    const expected = repo.writeToken
    const id = generation
    // 清理时仅阻断迟到响应；保留回执到下一次回调，以便提示用户重新核对。
    onCleanup(() => { generation++ })
    busy.value = true
    try {
      if (!expected) throw new Error('缺少仓库版本，请刷新。')
      const result = await invoke<MergeFlow>('git_merge_flow', { projectId, expected })
      if (id !== generation) return
      if (!result.token || !result.head || !result.target || !Array.isArray(result.files)) throw new Error('合并现场不完整。')
      const key = JSON.stringify([projectId, repo.root, expected, result.head, result.target, result.token])
      if (binding !== key && choices.value.size) {
        choices.value.clear()
        warning.value = '文件或索引已变化，整文件选择已撤销，请重新核对。'
      }
      binding = key
      flow.value = result
    } catch (error) {
      if (id !== generation) return
      choices.value.clear()
      warning.value = String(error) + ' 请保全编辑，用 git status 核对后刷新。'
    } finally {
      if (id === generation) busy.value = false
    }
  }, { immediate: true, flush: 'sync' })

  /** 只有显式允许的路径才能改变整份版本，已暂存内容不允许覆盖。 */
  function choose(file: MergeFile, side?: Side) {
    if (busy.value || confirmation.value || !flow.value?.files.includes(file) || !file.selectable || file.state === 'staged') return
    // 新选择已绑定当前现场，此时不再沿用旧选择的失效提示。
    if (side) {
      warning.value = ''
      choices.value.set(file.path, side)
    }
    else choices.value.delete(file.path)
  }

  /** 未知状态一律阻止继续；是否可中止始终由独立预检决定。 */
  const ready = computed(() => !!flow.value && flow.value.blocked === null && flow.value.files.every(file =>
    file.state === 'ready' || file.state === 'staged' || (file.selectable && choices.value.has(file.path))))

  /** 只核对，不写入。失败后废弃选择并重新读取，绝不自动执行确认。 */
  async function inspect(abort: boolean) {
    const current = context()
    const snapshot = flow.value
    if (!current || busy.value || confirmation.value || (!abort && !ready.value)) return
    const { projectId, repo } = current
    const expected = repo.writeToken
    if (!expected) return
    const id = ++generation
    busy.value = true
    warning.value = ''
    try {
      let next: Confirmation
      if (abort) {
        const review = await invoke<AbortReview>('git_merge_abort_review', { projectId, expected })
        next = { kind: 'abort', review, expected }
      } else {
        if (!snapshot) return
        const request = { expected, token: snapshot.token, choices: Array.from(choices.value, ([path, side]) => ({ path, side })) }
        const review = await invoke<Review>('git_merge_review', { projectId, request })
        next = { kind: 'continue', review, request }
      }
      if (id !== generation) return
      const result = next.review
      if (!result.ticket || !result.head || !result.target || !result.backup || !Array.isArray(result.files)
        || (snapshot && (result.head !== snapshot.head || result.target !== snapshot.target))
        || (next.kind === 'abort' && next.review.files.some(path => typeof path !== 'string' || !path))
        // 后端按同一清单顺序返回每个路径，包括净变化为空的已暂存结果。
        || (next.kind === 'continue' && (!next.review.tree || !next.review.message?.trim()
          || next.review.files.length !== snapshot?.files.length
          || next.review.files.some((file, i) => !file.path || file.path !== snapshot.files[i]?.path
            || !file.action || typeof file.diff?.content !== 'string')))) {
        throw new Error('合并两端已变化或核对结果不完整。')
      }
      confirmation.value = next
    } catch (error) {
      if (id !== generation) return
      choices.value.clear()
      warning.value = String(error) + ' 请先保全编辑，用 git status 检查索引和文件，重新核对后再操作。'
      await synchronize()
    } finally {
      if (id === generation) busy.value = false
    }
  }

  /** 仅接受当前可见回执。先消费票据，再进入工作台写锁，双击或过期事件均无效。 */
  async function confirm(item: Confirmation) {
    const current = context()
    if (!current || busy.value || item !== confirmation.value) return false
    const { projectId, repo } = current
    const { ticket } = item.review
    cancel()
    choices.value.clear()
    flow.value = undefined
    return write(repo, item.kind === 'abort', () => item.kind === 'abort'
      ? invoke<string>('git_merge_abort_apply', { projectId, expected: item.expected, ticket })
      : invoke<string>('git_merge_continue', { projectId, request: item.request, ticket }))
  }

  return { flow, choices, warning, busy, ready, confirmation, cancel, choose, inspect, confirm }
}
