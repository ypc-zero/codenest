<script setup lang="ts">
import { computed, defineAsyncComponent, nextTick, onMounted, onUnmounted, ref, watch } from 'vue'
import { useStorage } from '@vueuse/core'
import { isTauri } from '@tauri-apps/api/core'
import {
  ArrowLeft, CheckCircle2, CodeXml, Copy, Files, FileText, FolderOpen, GitBranch,
  GitCommitHorizontal, RefreshCw, Terminal, TriangleAlert, UserRound,
} from '@lucide/vue'
import { projectName } from '@/lib/projects'
import { storageKey } from '@/lib/storage'
import { copyPath, defaultTool, launch, launching, notify, repairProject } from '@/composables/useWorkspace'
import GitDiffPreview from './GitDiffPreview.vue'
import GitConflictPreview from './GitConflictPreview.vue'
/** 首次浏览才加载历史图。异步挂载期间最后选中的完整引用由 initialResource 接续。 */
const GitHistory = defineAsyncComponent(() => import('./GitHistory.vue'))
import { resourceDock } from '@/composables/useGitResourceDock'
import type { BranchRequest } from '@/lib/gitBranches'
import GitIdentityDialog from './GitIdentityDialog.vue'
import { useGitIdentity } from '@/composables/useGitIdentity'
import { useGitWorkbench } from '@/composables/useGitWorkbench'
import { useGitMergeRecovery } from '@/composables/useGitMergeRecovery'
import { useGitRecoveryPreview } from '@/composables/useGitRecoveryPreview'
import GitBranchMenu from './GitBranchMenu.vue'
import GitRemoteMenu from './GitRemoteMenu.vue'
import GitLinkUpstreamDialog from './GitLinkUpstreamDialog.vue'
import GitAddRemoteDialog from './GitAddRemoteDialog.vue'
import GitTagDialog from './GitTagDialog.vue'
import type { TagRequest, TagTarget } from '@/lib/gitTags'
import type { StashRequest, StashTarget } from '@/lib/gitStash'
import type { DiscardBackup } from '@/lib/gitDiscard'
import type { WorktreeRequest, WorktreeTarget } from '@/lib/gitWorktrees'
/** 工作树管理按需加载，项目总览不承担详情页开销。 */
const GitWorktreeDialog = defineAsyncComponent(() => import('./GitWorktreeDialog.vue'))
/** 仅使用搁置管理时加载分层预览。 */
const GitStashDialog = defineAsyncComponent(() => import('./GitStashDialog.vue'))
import { useGitAddRemote } from '@/composables/useGitAddRemote'
import { useGitLinkUpstream } from '@/composables/useGitLinkUpstream'
import { useGitAdvance } from '@/composables/useGitAdvance'
import { useGitRemote } from '@/composables/useGitRemote'
import { openGitFile, previewGit, type GitChange, type GitLayer, type GitMergeState } from '@/lib/git'
import type { Project } from '@/lib/types'
import type { GitTabStatus } from '@/lib/gitTabs'

/** 仅普通合并现场需要加载冲突列表及其复核逻辑。 */
const GitMergeFlow = defineAsyncComponent(() => import('./GitMergeFlow.vue'))
/** 首次打开资源栏才加载分支树。普通项目总览不查询分支。 */
const GitResourceTree = defineAsyncComponent(() => import('./GitResourceTree.vue'))
/** 只在本工作台主动发起成功时接续打开冲突列表。 */
const enterMerge = ref(false)
/** 仓库读取成功时不需要初始化表单和忽略模板，按目录检查结果加载。 */
const GitInitialize = defineAsyncComponent(() => import('./GitInitialize.vue'))
/** 首次打开 Git 工作台时加载比较与合并弹窗，避免首页提前解析。弹窗关闭动画期间保留实例以恢复焦点。 */
const GitAdvanceDialog = defineAsyncComponent(() => import('./GitAdvanceDialog.vue'))
/** 只有当前文件差异核对成功后才加载确认弹窗。 */
const GitConflictWriteDialog = defineAsyncComponent(() => import('./GitConflictWriteDialog.vue'))
/** 精细暂存确认按需加载，普通文件与历史预览不挂载弹窗。 */
const GitPartialDialog = defineAsyncComponent(() => import('./GitPartialDialog.vue'))
/** 仅发现待核对备份时加载弹窗，普通工作树不需要这个分块。 */
const GitMergeRecoveryDialog = defineAsyncComponent(() => import('./GitMergeRecoveryDialog.vue'))
/** 首次打开恢复预览时加载，关闭后保留实例以处理焦点返回。 */
const GitRecoveryPreviewDialog = defineAsyncComponent(() => import('./GitRecoveryPreviewDialog.vue'))

/** visible 表示前台标签，active 还要求上层无模态框。关闭设置不会触发多余的仓库读取。 */
const props = defineProps<{ project: Project; visible: boolean; active: boolean; tabPaths: string[] }>()
const emit = defineEmits<{ back: []; draft: [changed: boolean]; status: [value: GitTabStatus | null]; openGit: [id: string] }>()
/** 项目覆盖设置优先，缺少可用工具时隐藏相应入口。 */
const shortcuts = computed(() => (['editor', 'terminal'] as const).flatMap(kind => {
  const tool = defaultTool(props.project, kind)
  return tool ? [tool] : []
}))
const {
  fineStage, confirmPartial, discard, confirmDiscard,
  repository, directory, repositoryError, repositoryLoading, diff, conflict, diffError, diffLoading, selected,
  reviewingConflict, conflictReview, reviewConflict, cancelConflictReview, confirmConflict, invalidateConflict,
  writing, peerWriting, feedback, message, stagedCount, conflicted, historyRevision,
  open, synchronize, initialize, saveIdentity, fetchRemote, fastForward, applyMerge, pushCurrent, publishBranch, linkUpstream,
  addRemote, switchBranch, manageBranch, changeTag, manageStash, manageWorktree, select, toggleStaged, commit, dispose, finishMerge, aborting,
} = useGitWorkbench(() => props.visible, status => emit('status', status))
watch(() => [props.active, props.project.id, repository.value?.root], () => { enterMerge.value = false })
/** 首次进入历史时才查询，两个视图各自保留滚动位置和已选文件。 */
const currentView = ref<'changes' | 'history'>('changes')
const historyVisited = ref(false)
const historyView = ref<InstanceType<typeof GitHistory> | null>(null)
/** 自动同步保留屏幕内容。读回完成前停用依赖旧快照的写操作。 */
const updating = computed(() => repositoryLoading.value || !!writing.value || peerWriting.value)
/** 初次提交和待提交时显示配置摘要，手动刷新也要核对终端刚修改的配置。 */
const refreshCount = ref(0)
/** 焦点恢复、引用写入和手动刷新会同时影响条件身份配置及上游关系。 */
const revision = computed(() => historyRevision.value + refreshCount.value)
/** 上游预览弹窗关闭后使用当前工作台的云按钮恢复键盘焦点。 */
const remoteMenu = ref<InstanceType<typeof GitRemoteMenu> | null>(null)
const remoteState = useGitRemote({
  project: () => props.project, active: () => props.active, repository, updating, revision, fetchRemote,
})
/** 已有上游按跟踪关系比较，首次发布只使用单独选择的目标，二者都不沿用获取目标。 */
const advanceState = useGitAdvance({
  project: () => props.project, active: () => props.active, repository, updating, revision, synchronize, fastForward, pushCurrent, publishBranch,
  /** 外部发起的合并仍由用户主动进入，避免遮住已经打开的文件差异。 */
  async applyMerge(request) {
    const project = props.project.id
    const root = repository.value?.root
    await applyMerge(request)
    if (request.start && props.active && props.project.id === project && repository.value?.root === root && ordinaryMerge.value) {
      currentView.value = 'changes'
      enterMerge.value = true
    }
  },
  /** 预览与确认共用当前分支允许发布的远端清单。 */
  publishRemotes: remoteState.publishRemotes,
  /** 重读仓库后等待新跟踪状态，禁止在旧清单上重新预览。 */
  waitForTracking: remoteState.waitForTracking,
})
/** 关联入口与首次发布共享无上游的前提。分支需在独立弹窗内手选，不能沿用获取按钮的选择。 */
const linkState = useGitLinkUpstream({
  projectId: () => props.project.id, active: () => props.active, repository, revision, updating,
  remotes: remoteState.publishRemotes, linkUpstream, restoreFocus: () => remoteMenu.value?.focusTrigger(),
})
/** 添加远端属于仓库配置，无论当前有没有分支或提交，都要以完整远端清单检查名称。 */
const addRemoteState = useGitAddRemote({
  projectId: () => props.project.id, active: () => props.active, repository, revision, updating,
  remotes: computed(() => remoteState.tracking.value?.remotes ?? []), readingRemotes: remoteState.loading, addRemote,
  restoreFocus: restoreCompareFocus,
})
const identityState = useGitIdentity({
  project: () => props.project, active: () => props.active, repository, updating,
  revision, saveIdentity,
})
const { identity, summary, missing, loading: readingIdentity, editing: editingIdentity, open: editIdentity } = identityState
/** 空仓库和已有仓库的干净状态不能混用。 */
const firstCommit = computed(() => repository.value?.headState === 'unborn')
/** 首次提交只指出当前待做的一步，用户始终自行选择暂存范围。 */
const nextAction = computed(() => {
  if (!repository.value?.changes.length) return '向项目目录添加文件，然后刷新。'
  if (!stagedCount.value) return '先暂存要提交的文件。'
  if (missing.value) return '设置此仓库的姓名和邮箱。'
  return message.value.trim() ? '核对暂存内容后创建首次提交。' : '填写提交说明，创建首次提交。'
})
/** 上一次提交被 Git 以身份缺失拒绝时提供直接恢复入口，避免自动重试提交。 */
const identityRejected = computed(() => feedback.value?.error && feedback.value.text.includes('Git 提交身份未配置完整'))
/** 只使用本次仓库快照，不能从改动数量、上次预览或提交草稿推断合并进度。 */
const mergeState = computed(() => repository.value?.mergeState)
/** 警示按钮是弹窗的焦点返回点，切仓或进入历史后不抢焦点。 */
const recoveryTrigger = ref<HTMLButtonElement>()
const recovery = useGitMergeRecovery({
  project: () => props.project, active: () => props.active && currentView.value === 'changes', repository, updating,
})
/** 独立入口不依赖合并标记、当前视图或仓库读取结果。 */
const previewTrigger = ref<HTMLButtonElement>()
const previewVisited = ref(false)
const recoveryPreview = useGitRecoveryPreview(() => props.active, () => props.project)

/** 只接受当前导出成功页的回执，先退出原弹窗，关闭预览后统一回到顶栏。 */
function showRecoveryPreview(source?: string) {
  if (!props.active || recoveryPreview.opened.value) return
  if (source) {
    if (!recovery.opened.value || source !== recovery.destination.value) return
    recovery.close()
  }
  previewVisited.value = true
  void recoveryPreview.open(source)
}
/** 结论限定在索引和操作标记，不承诺内容正确、可继续或能恢复到合并前。 */
const operationTitles: Record<GitMergeState['phase'], string> = {
  /** 可从未解决组查看冲突详情。 */ conflicted: '普通合并中，仍有未解决的冲突',
  /** 包含无冲突但暂停的合并。 */ pendingCommit: '普通合并待提交，索引中已无冲突',
  /** 备份属于当前工作树，不能据此推断合并是否已完成。 */ recovery: 'CodeNest 有待核对的合并备份',
  /** 不对变基、拣选等给出普通合并建议。 */ other: '检测到其他 Git 操作',
  /** 标记不完整、发生变化或仅有未合并记录。 */ unknown: '无法确认当前 Git 操作',
}
/** 现场保留期间暂停改动页的普通写入，刷新后按最新快照恢复，保留原有提交草稿。 */
const writeDisabled = computed(() => previewGit || updating.value || !!mergeState.value)
/** 只有当前可操作的改动页保留精细选择，切到历史或被上层对话框覆盖时撤销旧确认。 */
const partialActive = computed(() => props.active && props.visible && currentView.value === 'changes'
  && !writeDisabled.value && !conflicted.value && !!repository.value?.writeToken)
const { selection: picks, review: partialReview, loading: preparing, unavailable, error: partialError, allSelected } = fineStage
/** 丢弃与还原复用精细暂存入口和焦点，独立核对实际写入的差异。 */
const { backups, loading: checkingDiscard, review: discardReview, error: discardError } = discard
/** 还原入口位于改动列表外，关闭核对时只有原按钮仍可见才返回。 */
let restoreTrigger: HTMLButtonElement | undefined

/** 窗口失焦、切到历史或其他标签后，连同在途的还原预览一起撤销。 */
function resetSelection() {
  restoreTrigger = undefined
  discard.cancel()
  fineStage.reset()
}
watch(partialActive, active => { if (!active) resetSelection() }, { flush: 'sync' })

/** 还原不能沿用当前文件的选区。备份路径只供人工查看，预览由后端按键查找。 */
function inspectRestore(event: MouseEvent, entry: DiscardBackup) {
  if (!partialActive.value || checkingDiscard.value || discardReview.value || picks.value || preparing.value) return
  restoreTrigger = event.currentTarget as HTMLButtonElement
  void discard.inspect(entry)
}

/** 关闭时仅恢复本次操作的来源焦点，切仓、失焦或确认写入后不抢焦点。 */
function focusDiscard() {
  if (!partialActive.value || checkingDiscard.value || discardReview.value || !document.hasFocus()) return
  const trigger = restoreTrigger
  restoreTrigger = undefined
  if (picks.value) focusPartial()
  else if (trigger?.isConnected && !trigger.disabled && trigger.offsetHeight) trigger.focus({ preventScroll: true })
}

/** 异步弹窗分块尚未挂载时，Esc 也能撤销在途核对。弹窗打开后的 Esc 由 Reka 处理。 */
function cancelPending(event: KeyboardEvent) {
  if (!checkingDiscard.value && !discardReview.value) return
  event.preventDefault()
  event.stopPropagation()
  discard.cancel()
}
/** 入口在读取期间变为取消按钮，用户已移开焦点时不抢回焦点。 */
const partialEntry = ref<HTMLButtonElement>()
// 在 Vue 卸载入口之前记录焦点归属；等 start 返回后入口可能已被移除。
watch(picks, (value, previous) => {
  if (value && !previous && partialEntry.value && document.activeElement === partialEntry.value) void nextTick(focusPartial)
})

/** 从确认框返回选择时定位上次操作的块或行，已切仓、刷新或完成写入则保持原焦点。 */
function focusPartial() {
  if (partialActive.value && picks.value && !partialReview.value && !checkingDiscard.value && !discardReview.value) {
    fileSplit.value?.querySelector<HTMLInputElement>('[data-pick][tabindex="0"]')?.focus()
  }
}

/** 主动取消才将焦点交回入口，窗口失焦和切仓只销毁内存中的预览。 */
async function exitPartial() {
  resetSelection()
  await nextTick()
  if (partialActive.value) partialEntry.value?.focus({ preventScroll: true })
}
/** 只放开普通合并中的单文件核对，不解除暂存、提交及其他合并现场的保护。 */
const desktopConflict = computed(() => !previewGit && isTauri() && mergeState.value?.phase === 'conflicted')
/** 普通双头合并在索引已清理时仍须提供继续与中止。 */
const ordinaryMerge = computed(() => desktopConflict.value || (!previewGit && isTauri() && mergeState.value?.phase === 'pendingCommit'))
/** 内置处理沿用原来的详情读取和单文件确认入口。 */
async function showBuiltin(change: GitChange) {
  if (!conflictActive.value || !repository.value?.changes.includes(change)) return
  limits.value.conflicts = Math.max(limits.value.conflicts, repository.value.changes.length)
  await select(change)
  await nextTick()
  if (conflictActive.value && selected.value === change) focusConflictFile()
}
/** 切换标签、进入历史、打开上层弹窗或其他标签开始写入后，必须重新核对差异。 */
const conflictActive = computed(() => desktopConflict.value && props.visible && props.active
  && currentView.value === 'changes' && !updating.value)
watch(conflictActive, active => { if (!active) cancelConflictReview() }, { flush: 'sync' })
const busy = computed(() => repositoryLoading.value || (currentView.value === 'history' && historyView.value?.busy))
/** 隐藏时仅登记引用可能改变，等用户查看历史再核对。 */
let historyDirty = false

/** 导航仅由前台标签发布，后台工作树的刷新不能改变当前资源入口。 */
watch([() => props.visible, repository], ([visible, repo]) => {
  if (visible) resourceDock.available = !!repo
}, { immediate: true })
/** 浏览目标只随标签保存。空值表示当前 HEAD，与实际检出分支分开维护。 */
const browsing = ref('')
/** 延迟加载完成且面板仍在前台时才转交搜索焦点。 */
const tree = ref<{ focusSearch: () => void }>()
watch(tree, instance => {
  if (instance && props.active && resourceDock.shown &&
    (resourceDock.overlay || document.activeElement?.matches('[aria-controls="git-resource-host"]'))) instance.focusSearch()
}, { flush: 'post' })

/** 单击只读历史。保留原改动页实例和提交草稿，首次挂载时直接从完整引用起步。 */
function browseResource(name: string) {
  if (!props.active || !repository.value || updating.value) return
  browsing.value = name
  historyDirty = false
  currentView.value = 'history'
  historyVisited.value = true
  void historyView.value?.browse(name)
}

/** 与顶栏共用工作树写锁和读回。检出不改变独立的浏览范围，历史由引用版本触发同步。 */
async function checkoutResource(request: BranchRequest) {
  if (!props.active || updating.value || !request.expected || request.expected !== repository.value?.writeToken) {
    throw new Error('仓库已变化，请刷新后重新确认。')
  }
  if (!await switchBranch(request)) throw new Error(feedback.value?.text || '仓库已变化，请刷新后重新确认。')
}

/** 打开侧栏比较前记住入口，关闭时避免跳到无关的上游按钮。 */
let fromResources = false
function compareBranch(reference: string, oid: string) {
  if (!props.active || updating.value || !repository.value) return
  fromResources = true
  void advanceState.inspectBranch(reference, oid)
}

/** 窄窗面板已让出空间时归还左栏触发器，宽窗则返回资源搜索。 */
function restoreCompareFocus() {
  if (!fromResources) return remoteMenu.value?.focusTrigger()
  fromResources = false
  if (!props.active) return
  if (tree.value) tree.value.focusSearch()
  else document.querySelector<HTMLButtonElement>('[aria-controls="git-resource-host"]')?.focus()
}

/** 侧栏入口只选定远端并展示预检。配置保存与联网仍分别由两个原有确认流程执行。 */
function configureRemote(name?: string) {
  if (!props.active || updating.value || remoteState.loading.value) return
  if (resourceDock.overlay) resourceDock.close()
  fromResources = true
  addRemoteState.open(name)
}

/** 选中已知远端后交给顶栏刷新本机状态，失效时不可自动切换目标。 */
function previewFetch(name: string) {
  if (!props.active || updating.value || !remoteState.tracking.value?.remotes.includes(name)) return
  if (resourceDock.overlay) resourceDock.close()
  remoteState.open(name)
}

/** 搁置详情始终读取指定记录，冲突暂存只允许当前进程创建的现场。 */
const stashTarget = ref<StashTarget>()
function openStash(target: StashTarget) {
  if (!props.active || !repository.value || updating.value || stashTarget.value || previewGit) return
  if (target.kind === 'save' && (writeDisabled.value || !repository.value.changes.length)) return
  if (target.kind === 'resolve' && !repository.value.stashConflict) return
  if (resourceDock.overlay) resourceDock.close()
  stashTarget.value = target
}

/** 先撤下已确认的弹窗，再让统一写入控制器读回。冲突与部分失败都回到改动页核对。 */
function applyStash(request: StashRequest) {
  if (!stashTarget.value || !props.active || updating.value || !repository.value) return
  stashTarget.value = undefined
  if (request.action !== 'drop') currentView.value = 'changes'
  void manageStash(request)
}

/** 打开详情不改变当前检出。保存入口节点，供宽窗和窄窗在 Esc 后恢复焦点。 */
const worktreeTarget = ref<WorktreeTarget>()
/** 原生选择器短暂夺取窗口焦点，不应在选择父目录后丢失新建表单。 */
let pickingParent = false
let worktreeTrigger: HTMLElement | null = null
function openWorktree(target: WorktreeTarget) {
  if (!props.active || !repository.value || updating.value || worktreeTarget.value || previewGit) return
  if (target.kind === 'add' && writeDisabled.value) return
  worktreeTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
  if (resourceDock.overlay) resourceDock.close()
  worktreeTarget.value = target
}

/** 若原行已被刷新替换，回到资源搜索。窄窗则回到打开面板的按钮。 */
function closeWorktree() {
  pickingParent = false
  const trigger = worktreeTrigger
  worktreeTarget.value = undefined
  worktreeTrigger = null
  void nextTick(() => {
    if (!props.active || worktreeTarget.value) return
    if (trigger?.isConnected && trigger.offsetHeight && !trigger.matches(':disabled')) trigger.focus()
    else if (tree.value) tree.value.focusSearch()
    else document.querySelector<HTMLButtonElement>('[aria-controls="git-resource-host"]')?.focus()
  })
}

/** 仅消费当前弹窗的确认。执行交给统一写入队列，失败也刷新分支占用。 */
function applyWorktree(request: WorktreeRequest) {
  const target = worktreeTarget.value
  if (!target || !props.active || writeDisabled.value || request.expected !== repository.value?.writeToken) return
  if (request.action === 'add' ? target.kind !== 'add' : target.kind !== 'view' ||
    target.entry.path !== request.selection.path || target.entry.token !== request.selection.token) return
  closeWorktree()
  void manageWorktree(request)
}

/** 已收录项目只切换已有标签。切仓后返回的旧请求不能抢走前台。 */
function showWorktree(id: string) {
  if (!props.active || worktreeTarget.value?.kind !== 'view') return
  closeWorktree()
  emit('openGit', id)
}

/** 标签确认仅属于打开时的项目和快照，外部刷新、切仓与并发写入都会撤销它。 */
const tagTarget = ref<TagTarget>()
let tagTrigger: HTMLElement | null = null
function openTag(target: TagTarget) {
  if (!props.active || !repository.value || writeDisabled.value || tagTarget.value) return
  tagTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null
  if (resourceDock.overlay) resourceDock.close()
  tagTarget.value = target
}

/** 关闭后焦点回到可用入口。窄窗已卸载资源树时使用外层触发器。 */
function closeTag() {
  tagTarget.value = undefined
  const trigger = tagTrigger
  tagTrigger = null
  void nextTick(() => {
    if (!props.active || tagTarget.value) return
    if (trigger?.isConnected && trigger.offsetHeight) trigger.focus()
    else document.querySelector<HTMLButtonElement>('[aria-controls="git-resource-host"]')?.focus()
  })
}

/** 确认在调用前同步消费，避免重复点击覆盖前一次处理结果。 */
function applyTag(request: TagRequest) {
  if (!tagTarget.value || !props.active || writeDisabled.value || tagTarget.value.action !== request.action) return
  closeTag()
  void changeTag(request)
}

watch([revision, repository, updating, () => props.active, () => props.project.id], () => {
  if (worktreeTarget.value) closeWorktree()
  stashTarget.value = undefined
  tagTarget.value = undefined
  tagTrigger = null
  if (!props.active) fromResources = false
}, { flush: 'sync' })

/** 历史页只改变可见范围，实际检出必须从明确确认的分支操作进入。 */
function showHistory() {
  historyVisited.value = true
  currentView.value = 'history'
  if (historyDirty) {
    historyDirty = false
    void historyView.value?.synchronize()
  }
}

/** 在任一页手动刷新都会更新顶栏和工作树状态，历史页还会重新加载首屏。 */
function refresh() {
  if (writing.value || peerWriting.value || repositoryLoading.value) return
  refreshCount.value++
  void open(props.project.id, props.project.path)
  if (currentView.value === 'history') void historyView.value?.reload()
  else historyDirty = historyVisited.value
}

/** 只更新当前正在阅读的历史页。后台标签会在重新激活时统一同步。 */
watch(historyRevision, () => {
  if (!historyVisited.value) return
  historyDirty = !props.visible || currentView.value !== 'history'
  if (!historyDirty) void historyView.value?.synchronize()
})

/** 未解决是列表分组，保留原始 GitChange 的 unstaged 层供刷新时匹配。 */
type FileGroup = 'conflicts' | GitLayer
/** 先列未解决路径，其余按原有的比较层展示。 */
const layers: Record<FileGroup, string> = {
  /** 只用于冲突检查，不提供暂存操作。 */ conflicts: '未解决',
  /** 索引相对 HEAD 的改动。 */ staged: '已暂存',
  /** 工作区相对索引的普通改动。 */ unstaged: '未暂存',
  /** 尚未纳入版本管理的文件。 */ untracked: '未跟踪',
}
/** Git porcelain 单字符状态对照。 */
const statuses: Record<string, string> = {
  M: '修改', A: '新增', D: '删除', R: '重命名', C: '复制', T: '类型变更', U: '冲突', '?': '未跟踪',
}
/** 合并文件的改动层与状态名称；两者相同时只显示一次。 */
const fileState = computed(() => {
  const change = selected.value
  if (!change) return ''
  if (change.status === 'U') return layers.conflicts
  const layer = layers[change.layer]
  const status = statuses[change.status] || change.status
  return layer === status ? layer : `${layer} · ${status}`
})
/** 每组独立限量加载；选中或切换差异不再重新分组。 */
const batchSize = 100
/** 切仓时分别重置各组的展开进度，同仓库刷新保留已展开的批次。 */
function initialLimits(): Record<FileGroup, number> {
  return { conflicts: batchSize, staged: batchSize, unstaged: batchSize, untracked: batchSize }
}
/** 只增加被点击分组的展示上限。 */
const limits = ref(initialLimits())
/** 每个未解决路径只进第一组，普通文件可同时保留已暂存和未暂存两条记录。 */
const groups = computed(() => {
  /** 按组收集原记录，保证选中态和暂存操作仍引用仓库快照里的对象。 */
  const files: Record<FileGroup, GitChange[]> = { conflicts: [], staged: [], unstaged: [], untracked: [] }
  /** 未解决组按路径计数。即使一条冲突被重复报告，也只保留第一个按钮。 */
  const unresolved = new Set<string>()
  for (const change of repository.value?.changes ?? []) {
    if (change.status !== 'U') files[change.layer].push(change)
    else if (!unresolved.has(change.path)) {
      unresolved.add(change.path)
      files.conflicts.push(change)
    }
  }
  return (Object.keys(layers) as FileGroup[]).map(layer => ({ layer, title: layers[layer], changes: files[layer] }))
})
/** 与仓库标签一致，按路径计数，避免部分暂存文件在改动总数中重复。 */
const changedPaths = computed(() => repository.value && new Set(repository.value.changes.map(change => change.path)).size)
/** 同一文件位于暂存区与工作区时，暂存将覆盖原暂存版本，需显式标识。 */
const partial = computed(() => {
  const changes = repository.value?.changes ?? []
  const staged = new Set(changes.filter(c => c.layer === 'staged').map(c => c.path))
  return new Set(changes.filter(c => c.layer === 'unstaged' && c.status !== 'U' && staged.has(c.path)).map(c => c.path))
})

/** 限定焦点查询在当前标签内，避免同名文件把焦点带到其他仓库。 */
const fileSplit = ref<HTMLElement | null>(null)

/** 键盘展开长列表后，焦点移动到本批的第一项，避免末批按钮移除后回到页面开头。 */
async function showMore(event: MouseEvent, layer: FileGroup) {
  /** 只在触发按钮所在分组内定位，原有条目数量就是新一批的起始下标。 */
  const group = (event.currentTarget as HTMLButtonElement).parentElement
  /** 记录展开前的上限，其他分组的展开进度保持不变。 */
  const offset = limits.value[layer]
  limits.value[layer] += batchSize
  if (event.detail !== 0) return
  await nextTick()
  group?.querySelectorAll<HTMLButtonElement>('.g-file-btn')[offset]?.focus()
}

/** 按回车或空格检查冲突时直达版本按钮，等待期间已移开焦点或切仓就不抢回焦点。 */
async function inspectFile(event: MouseEvent, change: GitChange) {
  /** 保存触发元素，异步返回时事件的 currentTarget 已失效。 */
  const trigger = event.currentTarget
  await select(change)
  if (event.detail !== 0 || change.status !== 'U') return
  await nextTick()
  if (!props.active || currentView.value !== 'changes' || selected.value !== change || document.activeElement !== trigger) return
  fileSplit.value?.querySelector<HTMLButtonElement>('.git-diff-col [aria-pressed="true"], .git-diff-col [role="alert"] button')?.focus()
}

/** 从冲突预览按 Esc 回到对应文件，继续用键盘检查后续路径。 */
function focusConflictFile() {
  if (selected.value?.status === 'U') fileSplit.value?.querySelector<HTMLButtonElement>('.g-file-btn[aria-pressed="true"]')?.focus()
}

/** 先把焦点交还文件列表，再通过已有同步队列获取新版本，避免重试时长列表被卸载并滚回顶部。 */
function retryConflict() {
  if (!props.active || updating.value || selected.value?.status !== 'U') return
  focusConflictFile()
  void synchronize()
}

/** 首行 50 字是写作提示，不强制截断说明。 */
const titleLength = computed(() => Array.from(message.value.split('\n', 1)[0]).length)
const commitHint = computed(() => conflicted.value ? '请先处理仓库中的冲突。'
  : !stagedCount.value ? '先暂存要提交的文件。' : '提交全部已暂存改动，使用本机 Git 的钩子和签名设置。')
const canCommit = computed(() => !writeDisabled.value && !editingIdentity.value && !readingIdentity.value
  && !!identity.value?.token && identity.value.root === repository.value?.root && !identityState.error.value
  && !conflicted.value && !!stagedCount.value && !!message.value.trim())

/** 只响应提交框内的快捷键，忽略中文输入法确认、长按和后台标签。 */
function submit(event: Event) {
  if (event instanceof KeyboardEvent && (event.isComposing || event.repeat)) return
  if (!props.active || currentView.value !== 'changes' || !canCommit.value) return
  if (missing.value) editIdentity()
  else if (identity.value) void commit(identity.value.token)
}

/** 分栏偏好独立于业务快照，默认 272px，窄窗保留至少一半空间展示差异。 */
const preferredWidth = useStorage(storageKey('git-split-v1'), 272)
const dragging = ref(false)
const splitWidth = computed(() => Math.max(190, Math.min(480, preferredWidth.value || 272)))

/** 按下时捕获指针；拖出细分隔条后仍可连续缩放，释放或取消时浏览器自动解除捕获。 */
function startResize(event: PointerEvent) {
  if (event.button !== 0) return
  const handle = event.currentTarget as HTMLElement
  handle.setPointerCapture(event.pointerId)
  dragging.value = true
}

/** 使用工作台自身左边界计算宽度，避免侧栏状态和屏幕缩放影响结果。 */
function resize(event: PointerEvent) {
  const handle = event.currentTarget as HTMLElement
  if (!handle.hasPointerCapture(event.pointerId) || !handle.parentElement) return
  const box = handle.parentElement.getBoundingClientRect()
  preferredWidth.value = Math.round(Math.max(190, Math.min(480, box.width / 2, event.clientX - box.left)))
}

/** 菜单始终绑定触发操作的层和文件，不依赖右侧正查看的文件。 */
const context = ref<{ change: GitChange; x: number; y: number; trigger: HTMLElement } | null>(null)
const menu = ref<HTMLElement | null>(null)

/** 同时兼容鼠标和键盘菜单键，按实际尺寸收进视口内。 */
async function showMenu(event: MouseEvent, change: GitChange) {
  const trigger = (event.currentTarget as HTMLElement).querySelector('button')!
  const bounds = trigger.getBoundingClientRect()
  const x = event.clientX || bounds.left
  const y = event.clientY || bounds.bottom
  context.value = { change, x, y, trigger }
  await nextTick()
  if (!menu.value || !context.value) return
  context.value.x = Math.max(4, Math.min(x, window.innerWidth - menu.value.offsetWidth - 4))
  context.value.y = Math.max(4, Math.min(y, window.innerHeight - menu.value.offsetHeight - 4))
  menu.value.querySelector<HTMLButtonElement>('button:enabled')?.focus()
}

/** 点击其他控件或切页时关闭菜单，Esc 则把焦点交回原文件。 */
function dismiss(restore = false) {
  if (restore) context.value?.trigger.focus({ preventScroll: true })
  context.value = null
}

/** 内容和磁盘版本可能不同，文件启动入口明确使用当前磁盘文件。 */
async function fileAction(action: 'copy' | 'stage' | 'reveal' | 'open', change = context.value?.change) {
  dismiss(true)
  if (!change || !props.active || !repository.value?.changes.includes(change)) return
  if (action === 'copy') return copyPath(change.path)
  if (action === 'stage') {
    if (!writeDisabled.value) return toggleStaged(change)
    return
  }
  try {
    await openGitFile(props.project.id, repository.value.root, change.path, action === 'reveal')
  } catch (error) {
    notify(String(error), true)
  }
}

watch([() => props.active, repository, currentView], () => dismiss())
/** 外部移走仓库后撤下旧历史，避免普通目录继续展示失效的提交和文件。 */
watch(directory, value => {
  if (!value) return
  currentView.value = 'changes'
  historyVisited.value = false
  historyDirty = false
})
watch(() => !!message.value.trim(), changed => emit('draft', changed), { immediate: true })
/** 修正路径或切换项目时重新识别仓库；文件内容仍只在用户选中后按需读取。 */
watch([() => props.project.id, () => props.project.path], () => {
  browsing.value = ''
  currentView.value = 'changes'
  historyVisited.value = false
  historyDirty = false
  limits.value = initialLimits()
  void open(props.project.id, props.project.path)
}, { immediate: true })
// 从外部编辑器或终端返回时，只有前台标签执行同步。无需常驻轮询或扫描其他项目。
function syncOnFocus() {
  if (!pickingParent) void synchronize()
}
onMounted(() => {
  window.addEventListener('focus', syncOnFocus)
  window.addEventListener('blur', resetSelection)
})
onUnmounted(() => {
  window.removeEventListener('focus', syncOnFocus)
  window.removeEventListener('blur', resetSelection)
  identityState.reset()
  remoteState.reset()
  advanceState.reset()
  recovery.close()
  dispose()
})
</script>

<template>
  <section class="island git-workbench" :aria-label="projectName(project) + ' Git 工作台'">
    <Teleport v-if="visible && active && resourceDock.shown && repository" to="#git-resource-host">
      <GitResourceTree ref="tree" :key="repository.root" :repo="repository" :project-id="project.id"
        :revision="revision" :busy="updating" :browsing="browsing" :overlay="resourceDock.overlay"
        :switch-branch="checkoutResource" @browse="browseResource" @close="resourceDock.close()"
        :remotes="remoteState.tracking.value?.remotes" :remote-loading="remoteState.loading.value" :remote-failure="remoteState.error.value"
        @compare="compareBranch" @manage="manageBranch" @tag="openTag" @stash="openStash" @worktree="openWorktree"
        @configure="configureRemote" @fetch="previewFetch" />
    </Teleport>
    <header class="git-bar">
      <div class="git-bar-l">
        <button type="button" class="btn ghost xs" @click="emit('back')"><ArrowLeft class="ic ic-sm" />返回</button>
        <strong :title="repository?.root || project.path">{{ projectName(project) }}</strong>
        <GitBranchMenu v-if="repository" :project-id="project.id" :repository="repository"
          :active="active" :disabled="updating" :switch-branch="switchBranch" @refresh="refresh" />
        <GitRemoteMenu v-if="repository" ref="remoteMenu" :repository="repository" :active="active" :busy="updating"
          :can-link="linkState.canOpen.value"
          :state="remoteState" @refresh="refresh" @advance="advanceState.inspect()" @push="advanceState.inspect(false, 'push')"
          @publish="advanceState.inspect(false, 'publish', $event)" @link="linkState.open($event)" @add="addRemoteState.open()" />
        <span v-if="previewGit" class="tag warn">只读演示</span>
      </div>
      <div class="git-bar-r">
        <button ref="previewTrigger" type="button" class="btn ghost xs" aria-haspopup="dialog" title="从已导出的合并备份预览原文件"
          :disabled="!active" @click="showRecoveryPreview()"><Files class="ic ic-sm" />恢复预览</button>
        <button v-if="repository" type="button" class="btn ghost xs icon" aria-label="配置提交身份" title="查看或设置此仓库的提交身份"
          :disabled="updating || !active" @click="editIdentity"><UserRound class="ic ic-sm" /></button>
        <button v-for="tool in shortcuts" :key="tool.id" type="button" class="btn ghost xs icon"
          :disabled="!project.available || !!launching" :title="'使用 ' + tool.name + ' 打开项目'"
          :aria-label="'使用 ' + tool.name + ' 打开项目'" @click="launch(project, tool)">
          <component :is="tool.kind === 'editor' ? CodeXml : Terminal" class="ic ic-sm" />
        </button>
        <div v-if="!directory" class="seg" role="group" aria-label="Git 视图">
          <button type="button" :class="{ active: currentView === 'changes' }" :aria-pressed="currentView === 'changes'" @click="currentView = 'changes'">
            改动 {{ changedPaths ?? '' }}
          </button>
          <button type="button" :class="{ active: currentView === 'history' }" :aria-pressed="currentView === 'history'" @click="showHistory">历史</button>
        </div>
        <button type="button" class="btn ghost xs icon" title="刷新" aria-label="刷新仓库" :disabled="!!writing || peerWriting || busy" @click="refresh">
          <RefreshCw class="ic ic-sm" :class="{ 'animate-spin': busy }" />
        </button>
      </div>
    </header>

    <p v-if="peerWriting" class="write-result" role="status">其他标签正在更新此工作树，完成后自动刷新。</p>
    <p v-else-if="writing === 'branch' && !feedback" class="write-result" role="status">正在更新本地分支…</p>
    <p v-else-if="writing === 'advance' && !feedback" class="write-result" role="status">正在快进当前分支…</p>
    <p v-else-if="writing === 'merge' && !feedback" class="write-result" role="status">{{ aborting ? '正在保护文件并中止合并…' : '正在核对并更新合并现场…' }}</p>
    <p v-else-if="writing === 'conflict' && !feedback" class="write-result" role="status">正在更新冲突文件，请勿同时编辑…</p>
    <p v-else-if="writing === 'discard' && !feedback" class="write-result" role="status">正在复核并覆盖工作区文件，请勿同时编辑…</p>
    <p v-else-if="writing === 'push' && !feedback" class="write-result" role="status">正在推送当前分支…</p>
    <p v-else-if="writing === 'publish' && !feedback" class="write-result" role="status">正在发布当前分支…</p>
    <p v-else-if="writing === 'link' && !feedback" class="write-result" role="status">正在关联已有上游…</p>
    <p v-else-if="writing === 'addRemote' && !feedback" class="write-result" role="status">正在保存远端配置…</p>
    <p v-else-if="writing === 'tag' && !feedback" class="write-result" role="status">正在更新本地标签…</p>
    <p v-else-if="writing === 'stash' && !feedback" class="write-result" role="status">正在核对搁置和工作树，请等待操作完成…</p>
    <p v-else-if="writing === 'worktree' && !feedback" class="write-result" role="status">正在复核并更新工作树，请勿同时修改目标目录…</p>
    <p v-else-if="feedback" class="write-result" :class="{ warning: feedback.warning }"
      :role="feedback.error ? 'alert' : 'status'">{{ feedback.text }}<button
      v-if="identityRejected && repository" class="btn xs" :disabled="updating" type="button" @click="editIdentity">配置提交身份</button></p>
    <div v-if="repository && !mergeState && (firstCommit || (stagedCount && currentView === 'changes'))" class="identity-row">
      <template v-if="firstCommit">
        <strong>首次提交</strong>
        <button v-if="currentView === 'history'" type="button" class="btn xs" @click="currentView = 'changes'">前往改动</button>
        <span v-else>{{ nextAction }}</span>
      </template>
      <span v-else>提交身份</span>
      <button type="button" class="btn ghost xs identity-summary" :disabled="updating || !active"
        :title="summary + ' · 查看配置来源'" :class="{ attention: missing || identity?.warning || identityState.error.value }" @click="editIdentity">
        <UserRound class="ic ic-xs" /><span>{{ summary }}</span>
        <TriangleAlert v-if="identity?.warning" class="ic ic-xs" :title="identity.warning" />
      </button>
    </div>
    <p v-if="repositoryError && currentView === 'history'" class="write-result" role="alert">工作树状态未更新，{{ repositoryError }}</p>
    <div v-show="currentView === 'changes'" class="changes-view" @keydown.esc.capture="cancelPending">
      <details v-if="!previewGit && backups.length" class="discard-history">
        <summary data-discard-history>还原丢弃 · {{ backups.length }}</summary>
        <p v-if="picks || preparing">请先退出选择，再预览还原。</p>
        <div v-for="entry in backups" :key="JSON.stringify([entry.path, entry.key, entry.backup])" class="backup-row">
          <div><bdi class="mono">{{ entry.path }}</bdi><br />明文备份　<bdi class="mono">{{ entry.backup }}</bdi></div>
          <button type="button" class="btn xs" aria-haspopup="dialog" :data-discard-restore="entry.path"
            :disabled="!partialActive || !!picks || preparing" @click="inspectRestore($event, entry)">预览还原</button>
        </div>
      </details>
      <p v-if="discardError" class="write-result" role="alert">{{ discardError }}</p>
      <div v-if="mergeState" class="merge-notice" :class="{ recovery: mergeState.phase === 'recovery' }"
        :role="mergeState.phase === 'recovery' ? 'alert' : 'status'">
        <TriangleAlert class="ic ic-sm" aria-hidden="true" />
        <div>
          <strong v-if="repository?.stashConflict">搁置应用冲突 · 原搁置仍保留</strong>
          <strong v-else>{{ operationTitles[mergeState.phase] }} · {{ ordinaryMerge ? '普通暂存和提交已停用' : '改动只读' }}</strong>
          <p v-if="mergeState.phase === 'recovery'">请先保全当前编辑和未跟踪文件，不要直接重试合并或提交。
            备份位于当前工作树管理目录下的 <code>codenest-merge-recovery</code>。请用 <code>git status</code> 和提交历史核对现场，处理后刷新。</p>
          <p v-else-if="repository?.stashConflict">选择冲突文件，在编辑器保存后核对并暂存。逐个处理完后再检查全部改动，原记录需另行删除。</p>
          <p v-else-if="!ordinaryMerge">请先备份操作期间的改动，包括未跟踪文件。中止可能丢失这些改动，无法保证恢复原状。在终端用 <code>git status</code> 核对，处理后刷新。</p>
        </div>
        <GitMergeFlow v-if="ordinaryMerge && repository && visible && active && currentView === 'changes'"
          :auto-open="enterMerge && !advanceState.opened.value" @entered="enterMerge = false"
          :key="JSON.stringify([project.id, repository.root])" :project="project" :repo="repository"
          :updating="updating" :synchronize="synchronize" :write="finishMerge" @builtin="showBuiltin" />
        <button v-if="mergeState.phase === 'recovery'" ref="recoveryTrigger" type="button" class="btn xs"
          aria-haspopup="dialog" :disabled="!recovery.ready.value" @click="recovery.inspect()">核对备份</button>
      </div>
      <p v-if="writing === 'stage' || writing === 'unstage'" class="write-result" role="status">
        {{ writing === 'stage' ? '正在暂存文件…' : '正在取消暂存…' }}
      </p>
      <GitInitialize v-if="directory" :key="project.path" :directory="directory" :active="active" :busy="updating"
        :initializing="writing === 'initialize'" @back="emit('back')" @initialize="initialize" @refresh="refresh" @repair="repairProject(project)" />
      <div v-else-if="repositoryLoading && !repository" class="empty-state" role="status">正在读取 Git 仓库…</div>
      <div v-else-if="repositoryError" class="empty-state" role="alert">
        <TriangleAlert class="ic" /><h3>无法读取 Git 仓库</h3><p>{{ repositoryError }}</p>
        <button type="button" class="btn primary" @click="refresh">重新读取</button>
      </div>
      <div v-else-if="mergeState && !repository?.changes.length" class="empty-state" role="status">
        <FileText class="ic" /><p>当前没有文件差异，仍需核对操作状态。</p>
      </div>
      <div v-else-if="firstCommit && !repository?.changes.length" class="empty-state" role="status">
        <FolderOpen class="ic" /><h3>仓库还没有提交</h3>
        <p>新建或复制文件到项目目录，刷新后选择要暂存的文件。</p>
        <p class="mono">{{ repository?.root }}</p>
        <button type="button" class="btn" :disabled="updating" @click="refresh">刷新文件</button>
      </div>
      <div v-else-if="repository && !repository.changes.length" class="empty-state" role="status">
        <CheckCircle2 class="ic" /><h3>工作区干净</h3><p>当前没有暂存或未暂存改动。</p>
      </div>
      <div v-else-if="repository" ref="fileSplit" class="git-split" :style="{ '--git-left': splitWidth + 'px' }">
        <section class="git-files" aria-label="改动文件">
          <div class="git-files-scroll">
            <template v-for="group in groups" :key="group.layer">
              <section v-if="group.changes.length" :aria-label="group.title" :class="{ unresolved: group.layer === 'conflicts' }">
                <h3 class="layer-hd">{{ group.title }}<span class="tab-num">{{ group.changes.length }}</span></h3>
                <div v-for="change in group.changes.slice(0, limits[group.layer])" :key="change.path" class="g-file"
                  :class="{ active: selected === change }" @contextmenu.prevent="showMenu($event, change)">
                  <button type="button" class="g-file-btn" :aria-pressed="selected === change" :disabled="writing === 'conflict' || writing === 'discard'"
                    :title="change.originalPath ? change.originalPath + ' → ' + change.path : change.path" @click="inspectFile($event, change)">
                    <span :class="['st-chip', change.status === '?' ? 'Q' : change.status]" :aria-label="statuses[change.status] || change.status">{{ change.status }}</span>
                    <span class="g-file-name">{{ change.path }}</span>
                    <span v-if="partial.has(change.path)" class="partial-chip"
                      :title="mergeState ? '该文件同时有已暂存和未暂存改动' : '该文件另有一层改动，暂存将使用完整的工作区版本'">部分</span>
                  </button>
                  <button v-if="!mergeState && change.status !== 'U'" type="button" class="stage-btn" :disabled="writeDisabled"
                    :aria-label="(change.layer === 'staged' ? '取消暂存 ' : '暂存 ') + change.path"
                    @click="toggleStaged(change)">{{ change.layer === 'staged' ? '取消' : '暂存' }}</button>
                </div>
                <button v-if="group.changes.length > limits[group.layer]" type="button" class="btn xs ghost"
                  @click="showMore($event, group.layer)">再显示 {{ Math.min(batchSize, group.changes.length - limits[group.layer]) }} 个文件</button>
              </section>
            </template>
          </div>
        </section>
        <div class="split-handle" :class="{ dragging }" role="separator" aria-label="改动文件栏宽度" title="拖动调整栏宽，双击复原"
          tabindex="0" aria-orientation="vertical" aria-valuemin="190" aria-valuemax="480" :aria-valuenow="splitWidth"
          @pointerdown.prevent="startResize" @pointermove="resize" @lostpointercapture="dragging = false"
          @dblclick="preferredWidth = 272" @keydown.left.prevent="preferredWidth = Math.max(190, splitWidth - 12)"
          @keydown.right.prevent="preferredWidth = Math.min(480, splitWidth + 12)" />
        <section class="git-diff-col" aria-label="文件差异" @keydown.esc="focusConflictFile">
          <div v-if="!selected" class="empty-state">
            <FileText class="ic" /><p>{{ conflicted ? '选择未解决的文件，查看工作区差异与冲突各阶段。' : '选择一个改动文件，查看具体内容。' }}</p>
          </div>
          <template v-else>
            <header class="diff-hd" :class="{ unresolved: selected.status === 'U' }">
              <span :key="selected.path" class="mono" :title="selected.path" :tabindex="selected.status === 'U' ? 0 : undefined">{{ selected.originalPath ? selected.originalPath + ' → ' : '' }}{{ selected.path }}</span>
              <span v-if="partial.has(selected.path)" class="tag warn">部分暂存</span>
              <span class="tag" :class="{ warn: selected.status === 'U' }">{{ fileState }}</span>
              <template v-if="selected.status === 'U' && repository.stashConflict">
                <button class="btn xs" type="button" :disabled="updating" @click="fileAction('open', selected)">在编辑器中打开</button>
                <button class="btn xs primary" type="button" :disabled="updating" @click="openStash({ kind: 'resolve', path: selected.path })">核对并暂存…</button>
              </template>
              <button v-if="!mergeState && selected.status !== 'U' && !picks && !preparing" type="button" class="btn xs" :disabled="writeDisabled"
                @click="toggleStaged(selected)">{{ selected.layer === 'staged' ? '取消整文件暂存' : '暂存整文件' }}</button>
            </header>
            <div v-if="diffLoading" class="empty-state" role="status">{{ selected.status === 'U' ? '正在读取冲突详情…' : '正在读取文件…' }}</div>
            <div v-else-if="diffError" class="empty-state" role="alert">
              <p>{{ diffError }}</p>
              <button v-if="selected.status === 'U'" class="btn xs" type="button" :disabled="updating" @click="retryConflict">刷新并重试</button>
              <button v-else class="btn xs" type="button" @click="select(selected)">重新读取</button>
            </div>
            <!-- 离开改动页即销毁内存试选，回到原路径也必须重新选择和核对。 -->
            <GitConflictPreview v-else-if="conflict && visible && currentView === 'changes'" :key="conflict.path"
              :detail="conflict" :project-id="project.id" :expected="repository.writeToken"
              :writable="conflictActive" :reviewing="reviewingConflict" @review="reviewConflict"
              @cancel-review="cancelConflictReview" @stale="invalidateConflict" />
            <template v-else-if="diff">
              <div v-if="!previewGit && !mergeState" class="partial-tools" @keydown.esc.stop.prevent="exitPartial">
                <span v-if="conflicted" role="status">仍有冲突，暂不能精细暂存。</span>
                <span v-else-if="unavailable" role="status">{{ unavailable }}</span>
                <template v-else-if="picks">
                  <span role="status">已选 {{ picks.selected.size }} 行</span>
                  <span class="keys">↑↓ 移动 · 空格选择 · Ctrl+Enter 预览{{ selected.layer === 'staged' ? '取消暂存' : '暂存' }}</span>
                  <button v-if="selected.layer === 'unstaged'" class="btn xs" type="button" data-partial-all
                    @click="fineStage.toggleAll">{{ allSelected ? '清空选择' : '全选改动' }}</button>
                  <button class="btn xs" type="button" @click="exitPartial">取消选择</button>
                  <button v-if="selected.layer === 'unstaged' && selected.status === 'M' && !repository.stashConflict"
                    class="btn xs danger" type="button" aria-haspopup="dialog" data-discard-review
                    :disabled="!picks.selected.size || !partialActive" :aria-busy="checkingDiscard"
                    @click="discard.inspect()">预览丢弃</button>
                  <button class="btn xs primary" type="button" aria-haspopup="dialog" :disabled="!picks.selected.size || !partialActive"
                    @click="fineStage.inspect">{{ selected.layer === 'staged' ? '预览取消暂存' : '预览暂存' }}</button>
                </template>
                <template v-else>
                  <button ref="partialEntry" class="btn xs" type="button" :disabled="!partialActive"
                    @click="preparing ? exitPartial() : fineStage.start()">{{ preparing ? '取消读取' : '按块或按行选择' }}</button>
                  <span v-if="preparing" role="status">正在核对文件版本…</span>
                  <span v-if="partialError" role="alert">{{ partialError }}</span>
                </template>
              </div>
              <GitDiffPreview :diff="fineStage.diff.value ?? diff" :selection="picks"
                @focus-row="fineStage.focus" @toggle="fineStage.toggle" @review="fineStage.inspect" @cancel="exitPartial" />
            </template>
          </template>
        </section>
      </div>
      <form v-if="!mergeState && repository?.changes.length" class="commit-bar" @submit.prevent="submit">
        <div class="commit-wrap">
          <textarea v-model="message" rows="1" aria-label="提交说明" :title="commitHint"
            placeholder="提交标题（Ctrl+Enter 直接提交），换行可补充说明…" :disabled="writing === 'commit'"
            @keydown.ctrl.enter.prevent="submit" />
          <span class="commit-len" :class="{ over: titleLength > 50 }">{{ titleLength }}/50</span>
        </div>
        <span v-if="conflicted" class="tag warn">请先处理冲突</span>
        <button type="submit" class="btn primary" :title="missing ? '设置身份后，再由你确认提交。' : commitHint" :disabled="!canCommit">
          <GitCommitHorizontal class="ic ic-sm" />{{ writing === 'commit' ? '正在提交…' : missing ? '先设置身份' : firstCommit ? '首次提交 ' + stagedCount + ' 项' : '提交 ' + stagedCount + ' 项' }}
        </button>
      </form>
    </div>
    <GitHistory v-if="historyVisited" v-show="currentView === 'history'" ref="historyView" :project-id="project.id"
      :allow-tag="!!repository && !writeDisabled" @tag="openTag({ action: 'create', commit: $event })"
      :initial-resource="browsing" @scope="browsing = $event === 'current' ? '' : $event" />
    <GitIdentityDialog :state="identityState" />
    <GitPartialDialog v-if="partialActive && partialReview" :review="partialReview"
      @cancel="partialReview = undefined" @confirm="partialActive && confirmPartial($event)" @restore-focus="focusPartial" />
    <GitPartialDialog v-if="partialActive && (checkingDiscard || discardReview)" :review="discardReview"
      :scope="allSelected ? '整文件' : '所选 ' + picks?.selected.size + ' 行'"
      @cancel="discard.cancel" @confirm-discard="partialActive && confirmDiscard($event)" @restore-focus="focusDiscard" />
    <GitConflictWriteDialog v-if="conflictActive && conflictReview" :review="conflictReview"
      @cancel="cancelConflictReview" @confirm="conflictActive && confirmConflict($event)"
      @restore-focus="conflictActive && !conflictReview && fileSplit?.querySelector<HTMLButtonElement>('[data-conflict-review]')?.focus()" />
    <GitMergeRecoveryDialog v-if="mergeState?.phase === 'recovery'" :state="recovery"
      @preview="showRecoveryPreview"
      @restore-focus="active && !recoveryPreview.opened.value && currentView === 'changes' && recoveryTrigger?.focus({ preventScroll: true })" />
    <GitRecoveryPreviewDialog v-if="previewVisited" :state="recoveryPreview"
      @restore-focus="active && !recovery.opened.value && previewTrigger?.focus({ preventScroll: true })" />
    <GitLinkUpstreamDialog :state="linkState" />
    <GitAddRemoteDialog :state="addRemoteState" />
    <GitWorktreeDialog v-if="worktreeTarget && repository" :project-id="project.id" :repo="repository"
      :target="worktreeTarget" :tabs="tabPaths" @picking="pickingParent = $event"
      @close="closeWorktree" @open-git="showWorktree" @apply="applyWorktree" />
    <GitStashDialog v-if="stashTarget && repository" :project-id="project.id" :repo="repository" :target="stashTarget"
      @close="stashTarget = undefined" @apply="applyStash" />
    <GitTagDialog v-if="tagTarget && repository" :project-id="project.id" :expected="repository.writeToken"
      :target="tagTarget" @close="closeTag" @apply="applyTag" />
    <GitAdvanceDialog :state="advanceState" :busy="updating" @restore-focus="restoreCompareFocus" />
    <Teleport to="body">
      <div v-if="context" class="git-menu-shield" @pointerdown.self="dismiss()" @contextmenu.prevent.self="dismiss()" @keydown.esc.stop.prevent="dismiss(true)">
        <div ref="menu" class="ctx-menu" :style="{ left: context.x + 'px', top: context.y + 'px' }" role="group"
          aria-label="改动文件操作" @focusout="!menu?.contains($event.relatedTarget as Node | null) && dismiss()">
          <button v-if="!mergeState && context.change.status !== 'U'" type="button" class="ctx-item" :disabled="writeDisabled" @click="fileAction('stage')">
            <span class="ctx-l"><GitBranch class="ic ic-xs" />{{ context.change.layer === 'staged' ? '取消暂存' : '暂存此文件' }}</span>
          </button>
          <button type="button" class="ctx-item" :disabled="previewGit || context.change.status === 'D'" @click="fileAction('open')">
            <span class="ctx-l"><CodeXml class="ic ic-xs" />在编辑器中打开</span>
          </button>
          <button type="button" class="ctx-item" :disabled="previewGit || context.change.status === 'D'" @click="fileAction('reveal')">
            <span class="ctx-l"><FolderOpen class="ic ic-xs" />在资源管理器中定位</span>
          </button>
          <button type="button" class="ctx-item" @click="fileAction('copy')"><span class="ctx-l"><Copy class="ic ic-xs" />复制相对路径</span></button>
        </div>
      </div>
    </Teleport>
  </section>
</template>

<style scoped>
/* Git 工作台在保留左侧项目导航的情况下，按自身宽度调整分栏。 */
.git-workbench { container-type: inline-size; min-width: 0; }
.git-bar-l { flex: 1; min-width: 0; }
.git-bar-l strong, .diff-hd .mono { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.changes-view { display: flex; flex-direction: column; flex: 1; min-height: 0; }
.discard-history { flex: none; max-height: 24vh; overflow: auto; border-bottom: 1px solid var(--line);
  padding: 5px 11px; color: var(--ink-2); font-size: 12px; }
.discard-history summary { width: fit-content; color: var(--ink); cursor: pointer; }
.backup-row { display: flex; align-items: center; justify-content: space-between; gap: 10px;
  padding: 6px 0; border-top: 1px solid var(--line); }
.backup-row div { min-width: 0; overflow-wrap: anywhere; white-space: pre-wrap; user-select: text; }
.backup-row button { flex: none; }
.merge-notice { display: flex; align-items: flex-start; gap: 7px; flex: none; padding: 7px 11px; background: var(--warn-bg); color: var(--warn-ink); font-size: 12px; line-height: 1.5; overflow-wrap: anywhere; }
.merge-notice .ic { flex: none; margin-top: 2px; }
.merge-notice p { margin: 1px 0 0; }
.merge-notice code { white-space: nowrap; }
.merge-notice button { flex: none; align-self: center; margin-left: auto; }
.git-split { grid-template-columns: min(var(--git-left), 50%) 5px minmax(0, 1fr); }
.split-handle { touch-action: none; }
.split-handle:focus-visible { outline: 1px solid var(--focus); }
.git-files-scroll h3 { margin: 0; }
.unresolved .layer-hd { color: var(--danger-ink); }
.unresolved .tab-num { padding: 0 4px; border-radius: var(--r-chip); background: var(--danger-bg); color: inherit; }
.g-file-btn { height: 100%; }
.st-chip { font-family: "Cascadia Code", Consolas, monospace; background: var(--soft); }
.st-chip.U { background: var(--danger-bg); color: var(--danger-ink); }
.stage-btn { flex-shrink: 0; }
.diff-hd .mono { min-width: 0; flex: 1; font-size: 11.6px; }
.partial-tools { display: flex; flex-wrap: wrap; gap: 5px 9px; align-items: center; padding: 5px 10px;
  border-bottom: 1px solid var(--line); font-size: 11.5px; color: var(--ink-2); overflow-wrap: anywhere; }
.partial-tools .keys { margin-right: auto; color: var(--ink-3); }
.partial-tools [role="alert"] { color: var(--danger-ink); }
.diff-hd.unresolved .mono { max-height: 3.2em; line-height: 1.5; overflow: auto; white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
.empty-state { min-height: 0; overflow: auto; padding: 12px; overflow-wrap: anywhere; }
.write-result { margin: 0; padding: 5px 11px; max-height: 5em; overflow: auto; color: var(--ok); font-size: 12px; white-space: pre-wrap; overflow-wrap: anywhere; user-select: text; }
.write-result[role='alert'] { color: var(--danger-ink); background: var(--danger-bg); }
.write-result.warning { color: var(--warn-ink); background: var(--warn-bg); }
.write-result button { margin-left:8px; }
.identity-row { display:flex; align-items:center; flex-wrap:wrap; gap:4px 9px; padding:4px 11px; border-bottom:1px solid var(--line); background:var(--island-alt); font-size:11.7px; color:var(--ink-2); }
.identity-row strong { color:var(--ink); font-weight:600; }
.identity-summary { min-width:0; max-width:100%; margin-left:auto; }
.identity-summary span { text-overflow:ellipsis; overflow:hidden; white-space:nowrap; }
.identity-summary .ic { flex:none; }
.identity-summary.attention { color:var(--warn-ink); background:var(--warn-bg); }
.git-menu-shield { position: fixed; inset: 0; z-index: 95; }
.commit-bar { align-items: center; }
/* 预留两组工具的空间，窄工作台先换行，仍保留恢复预览的文字入口。 */
@container (max-width: 710px) {
  .git-bar-l { flex-basis: 100%; }
  .git-bar-r { flex-wrap: wrap; }
}
@container (max-width: 580px) {
  .git-split { grid-template-columns: minmax(0, 1fr); grid-template-rows: 38% minmax(0, 1fr); }
  .split-handle { display: none; }
  .git-files { border-bottom: 1px solid var(--line); }
  .commit-bar { flex-wrap: wrap; gap: 5px; }
  .commit-wrap { flex-basis: 100%; }
}
</style>
