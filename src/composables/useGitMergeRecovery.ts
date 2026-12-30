import { computed, ref, shallowRef, watch, type Ref } from 'vue'
import type { GitDiff, GitRepository } from '@/lib/git'
import { readRecovery, readRecoveryDiff, type MergeRecovery, type RecoveryFile } from '@/lib/gitMergeRecovery'

/** 每个工作台标签独享一份核对结果。原生目录选择返回时会触发窗口同步，只按实际版本判断过期。 */
export function useGitMergeRecovery(ctx: {
  /** 当前项目及设置中的路径，修正路径时也要撤销旧结果。 */ project: () => { id: string; path: string }
  /** 只有当前台改动页未被其他弹窗遮挡时可操作。 */ active: () => boolean
  /** 仓库快照由工作台统一同步。 */ repository: Ref<GitRepository | null>
  /** 同步及其他标签写入期间暂停发起新操作。 */ updating: Readonly<Ref<boolean>>
}) {
  /** 清单和差异均不写入持久化状态。 */
  const opened = ref(false)
  const report = shallowRef<MergeRecovery | null>(null)
  const selected = shallowRef<RecoveryFile | null>(null)
  const diff = shallowRef<GitDiff | null>(null)
  const reading = ref(false)
  const comparing = ref(false)
  const problem = ref('')
  /** 任一时刻只接收最后一次请求，重复选择同名路径也不复用旧响应。 */
  let sequence = 0
  /** 限定在当前有备份的工作树，不能通过残留的按钮或快捷键跨项目查询。 */
  const root = computed(() => ctx.active() && ctx.repository.value?.mergeState?.phase === 'recovery'
    ? ctx.repository.value.root : null)
  const ready = computed(() => !!root.value && !ctx.updating.value && !reading.value)

  /** 清除令牌、文件正文和等待状态，失败后只允许重新核对。 */
  function reset(message = '') {
    sequence++
    report.value = selected.value = diff.value = null
    reading.value = comparing.value = false
    problem.value = message
  }

  /** 关闭或工作台销毁时即刻撤销所有在途读取。 */
  function close() {
    opened.value = false
    reset()
  }

  /** 每次打开或重新核对都从桌面端取新清单，不自动请求第一个文件。 */
  async function inspect() {
    if (!ready.value || !root.value) return
    reset()
    opened.value = reading.value = true
    /** 关闭后即使在相同仓库重新打开，旧结果也不得填入。 */
    const request = sequence
    try {
      const result = await readRecovery(ctx.project().id, root.value)
      if (request === sequence) report.value = result
    } catch (error) {
      if (request === sequence) reset(String(error))
    } finally {
      if (request === sequence) reading.value = false
    }
  }

  /** 接受当前清单项本身，切换时立即卸载旧正文，避免出现新标题配旧差异。 */
  async function select(file: RecoveryFile) {
    if (!ready.value || !report.value?.files.includes(file)) return
    const request = ++sequence
    selected.value = file
    comparing.value = true
    diff.value = null
    try {
      const result = await readRecoveryDiff(ctx.project().id, report.value.token, file.path)
      if (request === sequence) diff.value = result
    } catch (error) {
      // IPC 错误没有稳定的分类，保守撤销令牌，避免把过期清单交给其他操作。
      if (request === sequence) reset(String(error))
    } finally {
      if (request === sequence) comparing.value = false
    }
  }

  // 后台同步会在同一轮更新中先清空再替换仓库，等这一轮完成后再比较标量。
  watch([() => ctx.project().id, () => ctx.project().path, root], close)
  watch(() => ctx.repository.value?.writeToken, () => {
    if (opened.value) reset('工作树状态已变化，请重新核对备份。')
  })

  return { opened, report, selected, diff, reading, comparing, problem, ready, inspect, select, close }
}
