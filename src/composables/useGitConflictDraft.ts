import { computed, ref, watch } from 'vue'
import { loadGitConflictDetail, type GitConflictDetail } from '@/lib/git'
import type { GitConflictChoice } from '@/lib/gitConflictWrite'

/** 复核时必须沿用本次详情所属的项目、路径和仓库列表版本。 */
export interface ConflictPreviewProps {
  /** 当前工作台项目标识。 */ projectId: string
  /** 读取详情时使用的列表令牌，浏览器只读演示允许为空。 */ expected: string
  /** 当前路径的完整只读详情，刷新时整体替换。 */ detail: GitConflictDetail
}

/** 单块选择。两种拼接次序均不添加分隔符，未选用 null 表示，避免与空原文混淆。 */
export type ConflictChoice = GitConflictChoice | null

/** 一份详情独占的内存试选。只有全部选好且重新读取的工作区快照仍一致，才组装完整原文。 */
export function useGitConflictDraft(props: ConflictPreviewProps) {
  /** 无有效令牌或没有可选块时沿用原有的只读阶段浏览。 */
  const draft = computed(() => {
    /** 后端按能力返回，前端不从组合补丁中反推标记。 */
    const value = props.detail.draft
    return value?.token && value.blocks.length ? value : null
  })
  /** 当前浏览的块序号，内部从零开始。 */
  const index = ref(0)
  /** 每个位置只记录选项，不复制文件内容，也不进入工作台提交草稿。 */
  const choices = ref<ConflictChoice[]>([])
  /** 当前块可能因刷新或降级为只读阶段而消失。 */
  const block = computed(() => draft.value?.blocks[index.value])
  /** 导航后从对应位置恢复选中态。 */
  const choice = computed(() => choices.value[index.value])
  /** 空段同样是有效选择，只统计明确未选的块。 */
  const pending = computed(() => choices.value.filter(item => item === null).length)
  /** null 表示未通过复核，空字符串表示有效的空文件。 */
  const result = ref<string | null>(null)
  /** 仅在全文已生成时交付独立的逐块选项副本。有效的空文件也允许进入差异核对。 */
  const verifiedChoices = computed(() => result.value !== null && choices.value.every(item => item !== null)
    ? [...choices.value] : null)
  /** 复核期间只阻止重复提交查询，仍允许修改或撤销选择。 */
  const checking = ref(false)
  /** 当前复核的失败原因，不沿用上一次的成功结果。 */
  const error = ref('')
  /** 每次撤回预览都会使在途查询失效，包括改选后又选回原值的情况。 */
  let revision = 0

  /** 切换到索引版本或重新编辑时只撤回完整结果，保留本次详情内的选择。 */
  function hideResult() {
    revision++
    checking.value = false
    result.value = null
    error.value = ''
  }

  /** 详情上下文变化时同步清零，即使重新读取同一路径也不继承选择。 */
  watch([() => props.projectId, () => props.expected, () => props.detail], () => {
    hideResult()
    index.value = 0
    choices.value = draft.value?.blocks.map(() => null) ?? []
  }, { immediate: true, flush: 'sync' })

  /** 只允许选择当前块真实存在的片段。空基底与缺失基底分别处理。 */
  function choose(value: ConflictChoice) {
    if (!block.value || (value === 'base' && block.value.base === null) || value === choice.value) return
    hideResult()
    choices.value[index.value] = value
  }

  /** 复用原详情接口核对文件和快照，不把试选内容或快照令牌发给桌面端。 */
  async function previewResult() {
    /** 固定被试选的原始快照，禁止混用第二次读取的片段。 */
    const snapshot = draft.value
    if (!snapshot || pending.value || checking.value) return
    hideResult()
    checking.value = true
    /** 晚到的成功、失败和清理都必须属于同一次试选。 */
    const request = revision
    /** 路径来自已经由工作台核验的详情。 */
    const path = props.detail.path
    try {
      /** 即使索引和文件状态相同，工作区原文也可能被外部编辑器改过。 */
      const latest = await loadGitConflictDetail(props.projectId, path, props.expected)
      if (request !== revision) return
      if (latest.path !== path || latest.draft?.token !== snapshot.token) {
        error.value = latest.draftNote || '冲突快照已变化，请刷新仓库后重新试选。'
        return
      }
      /** 每段连同其前置普通原文照录，禁止 trim、按行切分或补写换行。 */
      const parts: string[] = []
      for (const [i, part] of snapshot.blocks.entries()) {
        parts.push(part.before)
        switch (choices.value[i]) {
          case 'first': parts.push(part.first); break
          case 'second': parts.push(part.second); break
          case 'both': parts.push(part.first, part.second); break
          case 'reverse': parts.push(part.second, part.first); break
          case 'base':
            if (part.base === null) return
            parts.push(part.base)
            break
          default: return
        }
      }
      result.value = parts.join('') + snapshot.tail
    } catch (cause) {
      if (request === revision) {
        /** 桌面命令可能直接返回中文错误字符串。 */
        const reason = cause instanceof Error ? cause.message : String(cause)
        error.value = '无法核对冲突快照，请刷新仓库后重试。' + reason
      }
    } finally {
      if (request === revision) checking.value = false
    }
  }

  return { draft, index, block, choice, pending, result, verifiedChoices, checking, error, choose, hideResult, previewResult }
}
