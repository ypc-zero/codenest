import { computed, onScopeDispose, ref, shallowRef, watch } from 'vue'
import { previewGit } from '@/lib/git'
import {
  readRecoveryPreview, rebuildRecovery, recoveryDesktop, recoveryTotals, type RecoveryPreview,
} from '@/lib/gitRecoveryPreview'
import { chooseDirectory } from './useWorkspace'

/** 每个前台工作台独享一份预览。窗口同步或现场消失不影响仓库外的副本。 */
export function useGitRecoveryPreview(active: () => boolean, project: () => { id: string; path: string }) {
  /** 面板可从顶栏打开，也可直接预览导出的回执目录。 */
  const opened = ref(false)
  const report = shallowRef<RecoveryPreview | null>(null)
  const problem = ref('')
  /** 同一时间只能执行一个原生操作，选择目录本身没有写入权限。 */
  const task = ref<'source' | 'reading' | 'parent' | 'writing' | null>(null)
  /** 待确认的父目录与原生端最终回执分开保存，不拼接输出路径。 */
  const parent = ref('')
  const destination = ref('')
  /** 即使重开的是同一目录，也丢弃上一次的结果和错误。 */
  let sequence = 0
  /** 只合计原件，避免将索引、缺失项或清单本身统计为待写入文件。 */
  const totals = computed(() => recoveryTotals(report.value?.files ?? []))
  /** 所有入口共享桌面限制，v1 与全缺失的清单不能进入确认页。 */
  const idle = computed(() => active() && opened.value && !task.value && !destination.value)
  const canRebuild = computed(() => idle.value && recoveryDesktop() && report.value?.version === 2 && totals.value.count > 0)

  /** 撤销预览凭据和未完成的确认。已发送的写入由原生端负责完成。 */
  function reset(error = '') {
    sequence++
    task.value = report.value = null
    parent.value = destination.value = ''
    problem.value = error
  }

  /** 工作台切换或销毁时清理所有状态，后台响应不能抢走新标签的焦点。 */
  function dispose() {
    opened.value = false
    reset()
  }
  // 同一轮渲染内即使先切走再切回，也不能继续使用原确认页的令牌。
  watch([active, () => project().id, () => project().path], dispose, { flush: 'sync' })
  onScopeDispose(dispose)

  /** 用户关闭弹窗不能把已提交的写入误当作取消。 */
  function close() {
    if (task.value !== 'writing') dispose()
  }

  /** 从导出回执或原生目录选择器读取。取消重选时保留原来的只读清单。 */
  async function inspect(source?: string) {
    if (!idle.value || parent.value || (!previewGit && !recoveryDesktop())) return
    const request = ++sequence
    try {
      if (!source && !previewGit) {
        task.value = 'source'
        const path = await chooseDirectory('选择已有的合并备份导出目录')
        if (request !== sequence || !path?.trim()) return
        source = path
      }
      report.value = null
      problem.value = ''
      task.value = 'reading'
      const result = await readRecoveryPreview(source ?? '')
      if (request === sequence) report.value = result
    } catch (error) {
      if (request === sequence) reset(String(error))
    } finally {
      if (request === sequence) task.value = null
    }
  }

  /** 顶栏先说明副本用途。只有已有回执或隔离的浏览器样本可直接预览。 */
  async function open(source?: string) {
    if (!active() || opened.value) return
    opened.value = true
    if (source || previewGit) await inspect(source)
  }

  /** 选择可信父目录后只转到确认页，原生选择器的回车不能触发重建。 */
  async function chooseParent() {
    if (!canRebuild.value || parent.value) return
    const request = ++sequence
    task.value = 'parent'
    try {
      const path = await chooseDirectory('选择仓库外可信的父目录')
      if (request === sequence && path?.trim()) parent.value = path
    } catch (error) {
      if (request === sequence) reset('无法选择父目录，' + String(error))
    } finally {
      if (request === sequence) task.value = null
    }
  }

  /** 返回清单即撤销待确认的路径，下一次必须重新选目录。 */
  function back() {
    if (!task.value) parent.value = ''
  }

  /** 只消费一次确认。失败也撤销令牌，需要重新预览，禁止直接补发写入。 */
  async function confirm() {
    if (!canRebuild.value || !parent.value || !report.value) return
    const request = ++sequence
    task.value = 'writing'
    try {
      const path = await rebuildRecovery(report.value, parent.value)
      if (request !== sequence) return
      reset()
      destination.value = path
    } catch (error) {
      if (request === sequence) reset(String(error))
    }
  }

  return { opened, report, problem, task, parent, destination, totals, canRebuild, open, inspect, chooseParent, back, confirm, close }
}
