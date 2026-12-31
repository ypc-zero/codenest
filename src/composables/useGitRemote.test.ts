import { nextTick, ref } from 'vue'
import { beforeEach, describe, expect, it, vi } from 'vitest'
import type { GitRepository } from '@/lib/git'
import { cancelGitFetch, loadGitTracking, previewGitFetch, type FetchPreview, type GitTracking } from '@/lib/gitRemote'
import { trackingSummary, useGitRemote } from './useGitRemote'

/** 每个桌面调用都有独立的结果，测试不连接任何真实远端。 */
vi.mock('@/lib/gitRemote', () => ({ loadGitTracking: vi.fn(), previewGitFetch: vi.fn(), cancelGitFetch: vi.fn() }))

/** 两个远端中，当前上游指向第二个，验证不能直接选择第一个。 */
const local: GitTracking = {
  root: 'D:/工作树', branch: 'main', headState: 'branch', remotes: ['backup', 'origin'],
  upstream: 'origin/main', upstreamRemote: 'origin', state: 'tracking', ahead: 2, behind: 3,
}
/** 初始工作树没有改动，不以存在待提交文件作为读取上游的条件。 */
const snapshot: GitRepository = {
  root: local.root, branch: 'main', headState: 'branch', changes: [], writeToken: '工作树版本',
}
/** 指向已核对远端的预览，无敏感路径和完整地址。 */
const target: FetchPreview = {
  root: local.root, remote: 'origin', endpoint: 'HTTPS · git.example', scope: '所有分支', token: '配置版本',
}

/** 手动决定异步命令的完成顺序，便于复现过期响应。 */
function deferred<T>() {
  let finish!: (value: T) => void
  const promise = new Promise<T>(resolve => { finish = resolve })
  return { promise, finish }
}

/** 用普通响应式引用模拟工作台的项目切换、仓库重读和版本变化。 */
function mount(activeInitially = true) {
  const project = ref({ id: '甲', path: local.root })
  const active = ref(activeInitially)
  const repository = ref<GitRepository | null>(snapshot)
  const revision = ref(0)
  const updating = ref(false)
  const fetchRemote = vi.fn().mockResolvedValue(undefined)
  const menu = useGitRemote({ project: () => project.value, active: () => active.value,
    repository, updating, revision, fetchRemote })
  return { project, repository, active, updating, revision, fetchRemote, menu }
}

/** 依次排空本地查询、预览和 Vue 监听，不用睡眠推断事件先后。 */
async function settle() {
  for (let index = 0; index < 5; index++) await nextTick()
}

describe('工作台上游与远端获取', () => {
  it('侧栏指定远端时只预览它，外部删除后不改为默认上游', async () => {
    const { menu, fetchRemote } = mount()
    await settle()
    menu.open('backup')
    await settle()
    expect(previewGitFetch).toHaveBeenCalledWith('甲', 'backup', snapshot.writeToken)
    expect(fetchRemote).not.toHaveBeenCalled()
    menu.close()
    vi.mocked(loadGitTracking).mockResolvedValue({ ...local, remotes: ['origin'] })
    menu.open('backup')
    await settle()
    expect(menu.problem.value).toContain('不存在')
    expect(menu.canConfirm.value).toBe(false)
    expect(previewGitFetch).toHaveBeenCalledTimes(1)
  })

  beforeEach(() => {
    vi.resetAllMocks()
    vi.mocked(loadGitTracking).mockResolvedValue(local)
    vi.mocked(previewGitFetch).mockImplementation(async (_, remote) => ({ ...target, remote }))
    vi.mocked(cancelGitFetch).mockResolvedValue(true)
  })

  it.each([
    [2, 3, '双方已分叉'], [0, 3, '落后 3'], [2, 0, '领先 2'], [0, 0, '本地记录的上游一致'],
    [null, 1, '无法确定'], [null, null, '无法确定'],
  ] as const)('本地独有 %s、上游独有 %s 时准确描述差异', (ahead, behind, expected) => {
    expect(trackingSummary({ ...local, ahead, behind })).toContain(expected)
  })

  it.each([
    ['unborn', '首次提交'], ['detached', '分离 HEAD'], ['gone', '本机找不到'], ['none', '未设置上游'], ['unknown', '无法确定'],
  ] as const)('状态 %s 不会被当作已经同步', (state, expected) => {
    expect(trackingSummary({ ...local, state })).toContain(expected)
  })

  it('本地上游消失时提示恢复分支，不建议用户连接远端', () => {
    const message = trackingSummary({ ...local, state: 'gone', upstream: 'local/topic', upstreamRemote: '.' })
    expect(message).toContain('跟踪的本地分支')
    expect(message).not.toContain('获取')
  })

  it('后台不查询，前台激活和引用更新只读本地，单纯暂存不会重算提交图', async () => {
    const { menu, active, repository, revision, fetchRemote } = mount(false)
    expect(loadGitTracking).not.toHaveBeenCalled()
    active.value = true
    await settle()
    expect(menu.label.value).toBe('↑2 ↓3')
    repository.value = { ...snapshot, writeToken: '新索引' }
    await settle()
    expect(loadGitTracking).toHaveBeenCalledTimes(1)
    revision.value++
    await settle()
    expect(loadGitTracking).toHaveBeenCalledTimes(2)
    expect(previewGitFetch).not.toHaveBeenCalled()
    expect(fetchRemote).not.toHaveBeenCalled()
  })

  it('上游查询期间短暂读回相同版本时，读回完成后恢复面板预检', async () => {
    const old = deferred<GitTracking>()
    vi.mocked(loadGitTracking).mockReturnValueOnce(old.promise)
    const { menu, updating, repository, fetchRemote } = mount()
    menu.open()
    updating.value = true
    await settle()
    old.finish(local)
    await settle()
    expect(menu.canConfirm.value).toBe(false)
    repository.value = { ...snapshot }
    updating.value = false
    await settle()
    expect(menu.canConfirm.value).toBe(true)
    expect(previewGitFetch).toHaveBeenCalledTimes(1)
    expect(fetchRemote).not.toHaveBeenCalled()
  })

  it('工作树暂时消失后不等待旧上游请求，迟到结果不覆盖同分支新状态', async () => {
    const old = deferred<GitTracking>()
    vi.mocked(loadGitTracking).mockReturnValueOnce(old.promise)
    const { menu, updating, repository } = mount()
    updating.value = true
    repository.value = null
    await settle()
    repository.value = { ...snapshot }
    updating.value = false
    await settle()
    expect(menu.label.value).toBe('↑2 ↓3')
    old.finish({ ...local, behind: 9 })
    await settle()
    expect(menu.label.value).toBe('↑2 ↓3')
  })

  it('先核对当前上游远端，切换目标会作废旧预览，迟到的结果不能覆盖新选择', async () => {
    const stale = deferred<FetchPreview>()
    vi.mocked(previewGitFetch).mockReturnValueOnce(stale.promise)
    const { menu, fetchRemote } = mount()
    menu.open()
    await settle()
    expect(previewGitFetch).toHaveBeenCalledWith('甲', 'origin', '工作树版本')
    await menu.confirm()
    expect(fetchRemote).not.toHaveBeenCalled()
    await menu.choose('backup')
    expect(menu.canConfirm.value).toBe(true)
    stale.finish(target)
    await settle()
    expect(menu.preview.value?.remote).toBe('backup')
    expect(menu.canConfirm.value).toBe(true)
    menu.close()
    await menu.confirm()
    expect(fetchRemote).not.toHaveBeenCalled()
  })

  it.each([[], ['one', 'two']] as string[][])('多个远端无上游或没有远端时不猜测获取目标 %s', async (...names) => {
    vi.mocked(loadGitTracking).mockResolvedValue({ ...local, state: 'none', remotes: names, upstream: null, upstreamRemote: null })
    const { menu } = mount()
    menu.open()
    await settle()
    expect(menu.selected.value).toBe('')
    expect(menu.canConfirm.value).toBe(false)
    expect(previewGitFetch).not.toHaveBeenCalled()
    if (!names.length) expect(menu.summary.value).toContain('未配置远端')
  })

  it('首次发布仅自动选择唯一可用远端，多个目标必须手选且与获取默认值相互独立', async () => {
    /** 无上游但获取配置已有默认远端时，发布仍需在两个目标中单独手选。 */
    const untracked: GitTracking = { ...local, state: 'none', upstream: null, ahead: null, behind: null }
    vi.mocked(loadGitTracking).mockResolvedValue(untracked)
    /** 使用真实的面板状态切换，确保用户收起再打开时不会沿用此前的手选结果。 */
    const { menu, fetchRemote } = mount()
    menu.open()
    await menu.waitForTracking()
    expect(menu.selected.value).toBe('origin')
    expect(menu.publishRemote.value).toBe('')
    menu.choosePublish('未配置的远端')
    expect(menu.publishRemote.value).toBe('')
    menu.choosePublish('backup')
    expect(menu.publishRemote.value).toBe('backup')
    expect(menu.selected.value).toBe('origin')
    expect(previewGitFetch).toHaveBeenCalledOnce()
    menu.close()
    menu.open()
    await menu.waitForTracking()
    expect(menu.publishRemote.value).toBe('')
    vi.mocked(loadGitTracking).mockResolvedValue({ ...untracked, upstreamRemote: null, remotes: ['backup'] })
    menu.retry()
    await menu.waitForTracking()
    expect(menu.publishRemote.value).toBe('backup')
    expect(menu.selected.value).toBe('backup')
    expect(fetchRemote).not.toHaveBeenCalled()
  })

  it.each([
    ['已跟踪', { state: 'tracking' }], ['上游缺失', { state: 'gone' }], ['无法确定', { state: 'unknown' }],
    ['未提交', { state: 'unborn', headState: 'unborn' }], ['分离', { state: 'detached', headState: 'detached' }],
    ['未检出分支', { headState: 'detached' }], ['未创建首个提交', { headState: 'unborn' }],
    ['仍有上游', { upstream: 'origin/main' }], ['无远端', { remotes: [] }], ['仅本地占位', { remotes: ['.', ''] }],
  ] as [string, Partial<GitTracking>][])('%s 时不提供首次发布候选', async (_, fields) => {
    /** 即使上游字段为空也必须同时检查实际跟踪枚举和仓库的检出状态。 */
    const item: GitTracking = { ...local, state: 'none', upstream: null, upstreamRemote: null, ahead: null, behind: null, ...fields }
    vi.mocked(loadGitTracking).mockResolvedValue(item)
    /** 分离和无提交场景使用一致的仓库与跟踪状态，避免仅靠身份不匹配挡住错误入口。 */
    const { menu, repository } = mount()
    repository.value = { ...snapshot, headState: item.headState }
    menu.open()
    await settle()
    expect(menu.tracking.value?.state).toBe(item.state)
    expect(menu.publishRemotes.value).toEqual([])
    menu.choosePublish('origin')
    expect(menu.publishRemote.value).toBe('')
  })

  it('连续点击只获取一次，隐藏后可返回原任务取消，等待命令结束才恢复确认入口', async () => {
    const task = deferred<void>()
    const { menu, fetchRemote, active } = mount()
    fetchRemote.mockReturnValueOnce(task.promise)
    menu.open()
    await settle()
    const pending = menu.confirm()
    await menu.confirm()
    expect(fetchRemote).toHaveBeenCalledTimes(1)
    const request = fetchRemote.mock.calls[0][0]
    expect(request).toEqual({ expected: '工作树版本', token: '配置版本', remote: 'origin', operationId: expect.any(String) })
    active.value = false
    await settle()
    expect(menu.opened.value).toBe(false)
    active.value = true
    menu.open()
    await Promise.all([menu.cancel(), menu.cancel()])
    expect(cancelGitFetch).toHaveBeenCalledExactlyOnceWith('甲', request.operationId)
    expect(menu.cancelling.value).toBe(true)
    expect(menu.fetching.value).toBe(true)
    task.finish()
    await pending
    await settle()
    expect(menu.fetching.value).toBe(false)
    expect(menu.opened.value).toBe(false)
    expect(loadGitTracking).toHaveBeenCalledTimes(2)
  })

  it('失败后必须手动重做预检，绝不自动再次获取', async () => {
    const { menu, fetchRemote } = mount()
    fetchRemote.mockRejectedValueOnce('网络不可用')
    menu.open()
    await settle()
    await menu.confirm()
    await settle()
    expect(menu.problem.value).toBe('网络不可用')
    expect(menu.canConfirm.value).toBe(false)
    expect(previewGitFetch).toHaveBeenCalledTimes(1)
    menu.retry()
    await settle()
    expect(menu.canConfirm.value).toBe(true)
    expect(previewGitFetch).toHaveBeenCalledTimes(2)
    expect(fetchRemote).toHaveBeenCalledTimes(1)
  })

  it('当前仓库发生变化时，拒绝旧工作树及旧版本的确认', async () => {
    const { menu, fetchRemote, repository } = mount()
    menu.open()
    await settle()
    expect(menu.canConfirm.value).toBe(true)
    repository.value = { ...snapshot, writeToken: '新版本' }
    await menu.confirm()
    expect(fetchRemote).not.toHaveBeenCalled()
    await settle()
    expect(menu.preview.value?.expected).toBe('新版本')
    repository.value = null
    await settle()
    expect(menu.opened.value).toBe(false)
    expect(menu.tracking.value).toBeNull()
  })

  it('工作树标识不符和预览指向错误远端时均不能获取', async () => {
    vi.mocked(loadGitTracking).mockResolvedValueOnce({ ...local, root: '其他目录' })
    const { menu, fetchRemote } = mount()
    menu.open()
    await settle()
    expect(menu.error.value).toBe('检出状态已变化，请刷新仓库后重试。')
    vi.mocked(previewGitFetch).mockResolvedValueOnce({ ...target, remote: '错误' })
    menu.retry()
    await settle()
    expect(menu.problem.value).toContain('已变化')
    await menu.confirm()
    expect(fetchRemote).not.toHaveBeenCalled()
  })

  it('修正项目路径时只取消旧任务，迟到的结果不改变新项目', async () => {
    const task = deferred<void>()
    const { menu, fetchRemote, project, repository } = mount()
    fetchRemote.mockReturnValueOnce(task.promise)
    menu.open()
    await settle()
    const pending = menu.confirm()
    vi.mocked(loadGitTracking).mockResolvedValue({ ...local, root: '新根', ahead: 4 })
    project.value = { id: '乙', path: '新根' }
    repository.value = { ...snapshot, root: '新根' }
    await settle()
    expect(cancelGitFetch).toHaveBeenCalledExactlyOnceWith('甲', fetchRemote.mock.calls[0][0].operationId)
    task.finish()
    await pending
    await settle()
    expect(menu.tracking.value?.root).toBe('新根')
    expect(menu.label.value).toBe('↑4 ↓3')
    expect(menu.opened.value).toBe(false)
  })
})
