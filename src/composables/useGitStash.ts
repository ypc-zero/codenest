import { computed, onScopeDispose, ref, shallowRef } from 'vue'
import type { GitChange, GitDiff, GitRepository } from '@/lib/git'
import { previewResolution, previewSave, stashDiff, stashFiles, type ResolutionPreview,
  type StashRequest, type StashTarget } from '@/lib/gitStash'

/** 一条唯一工作树路径。选中时同时取该文件的两层，未跟踪项必须主动加入。 */
export function stashChoices(changes: readonly GitChange[]) {
  const paths = new Map<string, { path: string; original: string | null; layers: Set<GitChange['layer']> }>()
  for (const change of changes) {
    const item = paths.get(change.path) ?? { path: change.path, original: null, layers: new Set<GitChange['layer']>() }
    item.original ||= change.originalPath
    item.layers.add(change.layer)
    paths.set(change.path, item)
  }
  return [...paths.values()]
}

/** 弹窗只绑定打开瞬间的仓库和目标。工作台在切仓、写入和外部刷新时销毁该实例。 */
export function useGitStash(projectId: string, repo: GitRepository, target: StashTarget) {
  const expected = repo.writeToken
  const entry = target.kind === 'view' ? target.entry : undefined
  const choices = target.kind === 'save' ? stashChoices(repo.changes) : []
  const paths = ref(choices.filter(row => !row.layers.has('untracked')).map(row => row.path))
  const message = ref('')
  const restoreIndex = ref(false)
  const files = shallowRef<GitChange[]>([])
  const selected = shallowRef<GitChange>()
  const diff = shallowRef<GitDiff>()
  const diffError = ref('')
  const reading = ref(false)
  const loading = ref(false)
  const problem = ref('')
  const pending = shallowRef<StashRequest>()
  /** 后端展开重命名的两端供展示。确认时仍发送原先选择，不能将旧路径算作另一次选择。 */
  const reviewPaths = shallowRef<string[]>([])
  const resolution = shallowRef<ResolutionPreview>()
  const canWrite = computed(() => !!expected && !repo.mergeState && repo.headState !== 'unborn')
  const clean = computed(() => canWrite.value && !repo.changes.length)
  /** 文件读取和弹窗预检各自取消；选中另一文件无需重读整条记录。 */
  let fileVersion = 0
  let version = 0
  let consumed = false

  /** 一次只展示当前选中的文件和对应层；失败不回显上一项内容。 */
  async function select(item: GitChange) {
    if (!entry || !files.value.includes(item)) return
    const ticket = ++fileVersion
    selected.value = item
    diff.value = undefined
    diffError.value = ''
    reading.value = true
    try {
      const result = await stashDiff(projectId, expected, entry, item)
      if (ticket === fileVersion) diff.value = result
    } catch (error) {
      if (ticket === fileVersion) diffError.value = String(error)
    } finally {
      if (ticket === fileVersion) reading.value = false
    }
  }

  /** 初次读取记录或重新核对冲突时，保证失败不能保留旧确认。 */
  async function inspect() {
    if (loading.value || consumed) return
    const ticket = ++version
    pending.value = undefined
    problem.value = ''
    loading.value = true
    try {
      if (target.kind === 'view') {
        const result = await stashFiles(projectId, expected, target.entry)
        if (ticket !== version) return
        files.value = result
        if (result.length) void select(result[0])
      } else if (target.kind === 'resolve') {
        const result = await previewResolution(projectId, expected, target.path)
        if (ticket !== version) return
        resolution.value = result
        pending.value = { action: 'resolve', expected, token: result.token, path: target.path }
      } else {
        if (!canWrite.value || !paths.value.length) throw new Error('请核对工作树状态和选择范围。')
        const input = message.value.trim()
        const chosen = [...paths.value]
        const result = await previewSave(projectId, expected, chosen, input)
        if (ticket !== version) return
        reviewPaths.value = result.paths
        pending.value = { action: 'save', expected, token: result.token, paths: chosen, message: input }
      }
    } catch (error) {
      if (ticket === version) problem.value = String(error)
    } finally {
      if (ticket === version) loading.value = false
    }
  }

  /** 单删和应用后删除均需独立确认；工作树不干净时仍可查看。 */
  function review(action: 'apply' | 'pop' | 'drop') {
    if (!entry || consumed || pending.value || loading.value || problem.value || !canWrite.value) return
    if (action !== 'drop' && !clean.value) return
    pending.value = action === 'drop' ? { action, source: entry, expected }
      : { action, source: entry, expected, restoreIndex: restoreIndex.value }
  }

  /** 提交的仅是已展示的请求；长按、连续点击或卸载均不能再用旧令牌。 */
  function consume() {
    if (consumed || !pending.value || loading.value || problem.value) return
    consumed = true
    return pending.value
  }

  onScopeDispose(() => { ++version; ++fileVersion; consumed = true })
  if (target.kind !== 'save') void inspect()
  return { entry, choices, paths, message, restoreIndex, files, selected, diff, diffError, reading, loading,
    problem, pending, reviewPaths, resolution, clean, canWrite, select, inspect, review, consume }
}
