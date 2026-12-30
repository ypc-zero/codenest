import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { computed, effectScope, h, nextTick, ref } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { useGitAdvance } from '@/composables/useGitAdvance'
import { useGitRemote } from '@/composables/useGitRemote'
import { useGitLinkUpstream } from '@/composables/useGitLinkUpstream'
import { useGitAddRemote } from '@/composables/useGitAddRemote'
import { useGitWorkbench } from '@/composables/useGitWorkbench'
import type { GitRepository } from '@/lib/git'
import type { IncomingComparison } from '@/lib/gitAdvance'
import type { PushPreview } from '@/lib/gitPush'
import type { GitTracking } from '@/lib/gitRemote'
import GitAdvanceDialog from './GitAdvanceDialog.vue'
import GitRemoteMenu from './GitRemoteMenu.vue'

/** 保留真实预览、工作台和命令封装，仅替换桌面边界。整个用例不会连接仓库或访问磁盘。 */
vi.mock('@tauri-apps/api/core', () => ({
  isTauri: () => true,
  invoke: (name: string, fields: Record<string, unknown>) => ipc(name, fields),
}))
/** 服务端渲染没有浏览器挂载点。只将两个浮层的内容留在原位，以检查实际生成的中文界面。 */
vi.mock('reka-ui', async original => {
  /** 无额外 DOM 的插槽容器，保留弹窗和菜单的真实内容。 */
  const { defineComponent } = await import('vue')
  /** 浮层不做跨节点传送，其他组件继续使用项目已安装的实现。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal, PopoverPortal: portal }
})

/** 主项目与子目录共享索引。文件有不同层的同名改动，避免读回时误选另一层。 */
const repo: GitRepository = {
  root: 'D:/项目/工作树', branch: 'topic', headState: 'branch', writeToken: '索引版本',
  changes: [
    { path: '说明.txt', originalPath: null, status: 'M', layer: 'staged' },
    { path: '说明.txt', originalPath: null, status: 'M', layer: 'unstaged' },
  ],
}
/** 实际上游在第二个远端，分支短名也与本地不同。 */
const tracking: GitTracking = {
  root: repo.root, branch: repo.branch, headState: 'branch', remotes: ['backup', 'team'],
  state: 'tracking', upstream: 'team/release', upstreamRemote: 'team', ahead: 1, behind: 0,
}
/** 用完整 SHA-256 标识检查确认页不会缩略、调换或拼装目标。 */
const preview: PushPreview = {
  root: repo.root, branch: repo.branch, upstream: 'team/release', remote: 'team',
  destination: 'refs/heads/release', endpoint: 'HTTPS · git.example', ahead: 1, behind: 0,
  comparison: { head: 'a'.repeat(64), base: 'a'.repeat(64), target: 'b'.repeat(64), version: '固定范围' },
  blockedReason: null, token: '确认版本',
}
/** 发布到与原获取默认目标不同的远端，使用 SHA-256 空树和完整提交标识核验两个步骤。 */
const publication: PushPreview = {
  ...preview, remote: 'backup', endpoint: 'SSH · backup.example', upstream: 'backup/topic', destination: 'refs/heads/topic',
  comparison: { initial: true, head: '0'.repeat(64), base: '6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321',
    target: preview.comparison.target, version: '本地可达历史' },
  token: '发布版本',
}
/** 每次测试独立决定推送的结束顺序、成功警告或拒绝内容。 */
const push = vi.fn<() => Promise<string | null>>()
/** 只有推送明确成功且写回跟踪引用后，模拟的本地记录才会与远端同步。 */
let synchronized = false
/** 捕捉所有命令，未声明的命令一律拒绝，便于发现不应发生的联网或仓库写入。 */
const ipc = vi.fn<(name: string, fields: Record<string, unknown>) => Promise<unknown>>()
/** 只模拟本机已有的分支和文件，获取目标切换不修改跟踪关系。 */
async function respond(name: string, fields: Record<string, unknown>) {
  switch (name) {
    case 'git_repository': return fields.projectId === '乙' ? { ...repo, root: 'D:/其他工作树' } : repo
    case 'git_tracking': return { ...tracking, root: fields.projectId === '乙' ? 'D:/其他工作树' : repo.root, ahead: synchronized ? 0 : 1 }
    case 'git_file_diff': return { kind: 'patch', content: '+' + fields.layer }
    case 'git_fetch_preview': return { root: repo.root, remote: fields.remote, endpoint: '获取主机', scope: '分支', token: '获取版本' }
    case 'git_push_preview': return preview
    case 'git_incoming_page': return { commits: [
      { oid: preview.comparison.target, subject: '本地提交', author: '甲', date: '', parents: [preview.comparison.head] },
    ], hasMore: false }
    case 'git_incoming_files': return [{ path: '已提交.txt', originalPath: null, status: 'M' }]
    case 'git_push_current': {
      /** 警告或拒绝后仍需重新核对本机跟踪记录，不能由界面直接将领先计数清零。 */
      const warning = await push()
      synchronized = warning === null
      return warning
    }
    case 'git_cancel_push': return true
    default: throw new Error('意外的桌面命令 ' + name)
  }
}

/** 只在明确返回成功后提供新上游，警告、取消和拒绝时仍返回未配置的本地状态。 */
function simulatePublication() {
  ipc.mockImplementation(async (name, fields) => {
    if (name === 'git_tracking') return synchronized
      ? { ...tracking, upstream: publication.upstream, upstreamRemote: publication.remote, ahead: 0 }
      : { ...tracking, state: 'none', upstream: null, upstreamRemote: null, ahead: null, behind: null }
    if (name === 'git_publish_preview') return publication
    if (name === 'git_incoming_files') return [{ path: '已提交.txt', originalPath: null, status: 'A' }]
    if (name === 'git_publish_branch') {
      /** 由用例决定写入是否完成，等待期间取消只能申请，不能立即解锁。 */
      const warning = await push()
      synchronized = warning === null
      return warning
    }
    return respond(name, fields)
  })
}

/** 同步清理已挂载的工作台和 Vue 监听，防止其他用例接到本轮的写入通知。 */
const cleanups: Array<() => void> = []
/** 排空 IPC 包装及跟踪查询各自的微任务，让测试按实际完成顺序运行。 */
async function settle() {
  for (let index = 0; index < 8; index++) await nextTick()
}

/** 与工作台组件使用相同的组合逻辑，既验证菜单与弹窗的内容，也覆盖写入完成后的联动。 */
async function mount(id: string) {
  /** 单独保管每个项目标签的监听。 */
  const scope = effectScope()
  /** 工作台、远端面板和比较弹窗共用同一个版本和写入状态。 */
  const tab = scope.run(() => {
    /** 当前项目可切换路径或标识，以模拟挂载期间切仓。 */
    const project = ref({ id, path: repo.root })
    /** 非前台项目不能发出新的写入。 */
    const active = ref(true)
    /** 仓库读回和同树互斥由真实工作台执行。 */
    const work = useGitWorkbench(() => active.value)
    /** 复用工作台的真实版本递增和跨标签忙碌状态。 */
    const context = {
      project: () => project.value, active: () => active.value, repository: work.repository, revision: work.historyRevision,
      updating: computed(() => work.repositoryLoading.value || !!work.writing.value || work.peerWriting.value),
    }
    /** 获取与推送共享互斥，预览方向和远端选择则各自独立。 */
    const menu = useGitRemote({ ...context, fetchRemote: work.fetchRemote })
    /** 操作交给真实工作台，只在最外层截获 IPC。 */
    const dialog = useGitAdvance({
      ...context, synchronize: work.synchronize, fastForward: work.fastForward, applyMerge: work.applyMerge, pushCurrent: work.pushCurrent,
      publishRemotes: menu.publishRemotes, waitForTracking: menu.waitForTracking, publishBranch: work.publishBranch,
    })
    /** 已有分支关联从未设置上游的清单中选择。写入与读回沿用真实工作台。 */
    const link = useGitLinkUpstream({
      ...context, projectId: () => project.value.id, remotes: menu.publishRemotes,
      linkUpstream: work.linkUpstream, restoreFocus: vi.fn(),
    })
    /** 添加远端与上游选择共用跟踪读回和原生写入互斥，未提交时也可新建远端配置。 */
    const add = useGitAddRemote({
      ...context, projectId: () => project.value.id, remotes: computed(() => menu.tracking.value?.remotes ?? []),
      readingRemotes: menu.loading, addRemote: work.addRemote, restoreFocus: vi.fn(),
    })
    return { work, project, active, menu, dialog, link, add }
  })!
  cleanups.push(() => { tab.work.dispose(); scope.stop() })
  await tab.work.open(id, repo.root)
  await settle()
  return tab
}

describe('工作台推送、首次发布与跟踪读回', () => {
  beforeEach(() => {
    vi.resetAllMocks()
    synchronized = false
    ipc.mockImplementation(respond)
    push.mockResolvedValue(null)
  })
  afterEach(() => {
    for (const cleanup of cleanups.splice(0)) cleanup()
  })

  it.each(['正常', '警告', '拒绝'])('关联已有分支返回%s时只提交一次配置，保留同树草稿且读取真实上游', async result => {
    /** 在 IPC 上模拟分支在获得配置之前没有上游，写入完成后通过工作台的重读发现新关系。 */
    const request = { expected: repo.writeToken, remote: 'team', remoteBranch: 'release', token: '关联版本' }
    /** 通过手动结束调用检查等待期间的同树互斥和重复点击。 */
    let finish!: () => void
    ipc.mockImplementation(async (name, fields) => {
      if (name === 'git_tracking') return synchronized ? tracking
        : { ...tracking, state: 'none', upstream: null, upstreamRemote: null, ahead: null, behind: null }
      if (name === 'git_upstream_choices') return ['main', 'release']
      if (name === 'git_upstream_preview') return {
        ...tracking, remote: request.remote, remoteBranch: request.remoteBranch, token: request.token,
        head: preview.comparison.target, target: preview.comparison.base,
      }
      if (name === 'git_link_upstream') {
        await new Promise<void>(resolve => { finish = resolve })
        if (result === '拒绝') throw new Error('配置有外部锁')
        synchronized = true
        return result === '警告' ? '已写入，请核对设置。' : null
      }
      return respond(name, fields)
    })
    /** 关联时主项目和子目录都应保留自己的草稿。 */
    const { menu, work, link } = await mount('关联项目')
    /** 同树标签由工作台完成事件触发读回。 */
    const peer = await mount('关联子项目')
    work.message.value = '主项目草稿'
    peer.work.message.value = '子项目草稿'
    await work.select(repo.changes[1])
    menu.open()
    await settle()
    /** 即使还没有手动选择发布远端，也可以进入已有上游的远端选择器。 */
    const panel = () => renderToString(h(GitRemoteMenu, { state: menu, repository: repo, active: true, busy: false, canLink: link.canOpen.value }))
    expect(await panel()).toContain('关联已有上游…')
    expect(await panel()).not.toMatch(/link-upstream"[^>]*disabled/)
    menu.close()
    link.open()
    expect(link.remote.value).toBe('')
    await link.chooseRemote(request.remote)
    await link.chooseBranch(request.remoteBranch)
    link.review()
    expect(link.canConfirm.value).toBe(true)
    /** 两次同步点击仍只启动一次原生写入。 */
    const pending = link.confirm()
    await link.confirm()
    await settle()
    expect(work.writing.value).toBe('link')
    expect(peer.work.peerWriting.value).toBe(true)
    expect(ipc.mock.calls.filter(([name]) => name === 'git_link_upstream')).toEqual([
      ['git_link_upstream', { projectId: '关联项目', ...request }],
    ])
    finish()
    await pending
    await settle()
    expect(link.opened.value).toBe(result === '拒绝')
    expect(link.canConfirm.value).toBe(false)
    expect(work.feedback.value?.error).toBe(result === '拒绝')
    if (result === '拒绝') expect(link.problem.value).toBe('配置有外部锁')
    else if (result === '警告') expect(work.feedback.value).toMatchObject({ warning: true, text: '已写入，请核对设置。' })
    else expect(work.feedback.value?.text).toContain('team/release')
    expect(work.selected.value?.layer).toBe('unstaged')
    expect(work.message.value).toBe('主项目草稿')
    expect(peer.work.message.value).toBe('子项目草稿')
    for (const state of [menu, peer.menu]) expect(state.tracking.value?.upstream).toBe(result === '拒绝' ? null : 'team/release')
    expect(ipc.mock.calls.map(([name]) => name)).not.toContain('git_fetch_remote')
    expect(ipc.mock.calls.some(([name]) => /git_(publish|push)_/.test(name))).toBe(false)
    if (result !== '拒绝') {
      menu.open()
      await settle()
      expect(await panel()).not.toContain('关联已有上游…')
      expect(await panel()).toContain('预览推送')
    }
  })

  it.each([
    ['unborn', '正常'], ['detached', '正常'], ['branch', '正常'], ['branch', '警告'], ['branch', '拒绝'],
  ] as const)('%s 状态添加首个远端返回%s，保护其他标签和草稿且不启动传输', async (headState, result) => {
    /** 当前检出位置是界面和跟踪查询的共同依据，新远端只有在重读配置后才能使用。 */
    const tree = { ...repo, headState }
    /** URL 只能传给两个允许的命令，错误或警告中不能包含令牌和地址。 */
    const request = { expected: repo.writeToken, remote: 'origin', address: 'https://git.example/private/path', token: '本轮预览' }
    /** 分开触发写入和完成，精确测试操作期间的同树互斥。 */
    let finish!: () => void
    ipc.mockImplementation(async (name, fields) => {
      if (name === 'git_repository') return tree
      if (name === 'git_tracking') return {
        ...tracking, headState, state: headState === 'branch' ? 'none' : headState,
        upstream: null, upstreamRemote: null, ahead: null, behind: null, remotes: synchronized ? ['origin'] : [],
      }
      if (name === 'git_add_remote_preview') return {
        root: tree.root, remote: request.remote, endpoint: 'HTTPS · git.example',
        fetchSpec: '+refs/heads/*:refs/remotes/origin/*', token: request.token,
      }
      if (name === 'git_add_remote') {
        await new Promise<void>(resolve => { finish = resolve })
        if (result === '拒绝') throw new Error('配置锁冲突 ' + request.address)
        synchronized = true
        return result === '警告' ? request.token : null
      }
      return respond(name, fields)
    })
    /** 根项目和子目录同时持有互不共享的编辑内容。 */
    const { menu, work, add } = await mount('新增项目')
    /** 使用同一个工作树，同时观察其他标签的查询和更新。 */
    const peer = await mount('新增子项目')
    work.message.value = '草稿甲'
    peer.work.message.value = '草稿乙'
    await work.select(repo.changes[1])
    menu.open()
    await settle()
    /** 无远端情况下菜单中不应出现可点击的获取和发布按钮。 */
    const panel = () => renderToString(h(GitRemoteMenu, { state: menu, repository: tree, active: true, busy: false, canLink: false }))
    expect(await panel()).toContain('添加远端…')
    expect(await panel()).not.toMatch(/确认获取|预览发布|关联已有上游/)
    menu.close()
    add.open()
    expect(add.input.remote).toBe('origin')
    add.input.address = request.address
    await add.inspect()
    expect(add.canConfirm.value).toBe(true)
    expect(ipc.mock.calls.some(([name]) => name === 'git_add_remote')).toBe(false)
    /** 第二次操作必须等第一次读回后重新预检，不能排队复用确认。 */
    const pending = add.confirm()
    await add.confirm()
    await settle()
    expect(work.writing.value).toBe('addRemote')
    expect(peer.work.peerWriting.value).toBe(true)
    expect(add.input.address).toBe('')
    expect(ipc.mock.calls.filter(([name]) => name === 'git_add_remote')).toEqual([
      ['git_add_remote', { projectId: '新增项目', ...request }],
    ])
    finish()
    await pending
    await settle()
    expect(add.opened.value).toBe(result === '拒绝')
    expect(add.canConfirm.value).toBe(false)
    expect(work.feedback.value?.error).toBe(result === '拒绝')
    if (result === '拒绝') expect(add.problem.value).toContain('等待其他 Git 操作')
    else if (result === '警告') expect(work.feedback.value).toMatchObject({ warning: true, error: false })
    else expect(work.feedback.value?.text).toContain('已添加远端“origin”')
    expect(JSON.stringify([work.feedback.value, add.problem.value])).not.toMatch(/本轮预览|private|git\.example/)
    expect(work.message.value).toBe('草稿甲')
    expect(peer.work.message.value).toBe('草稿乙')
    expect(work.selected.value?.layer).toBe('unstaged')
    for (const state of [menu, peer.menu]) {
      expect(state.tracking.value?.remotes).toEqual(synchronized ? ['origin'] : [])
      expect(state.publishRemotes.value).toEqual(synchronized && headState === 'branch' ? ['origin'] : [])
    }
    expect(ipc.mock.calls.some(([name]) => /git_(?:push|publish|link_upstream|fetch_remote)/.test(name))).toBe(false)
    if (synchronized) {
      menu.open()
      await settle()
      expect(await panel()).toContain('添加远端…')
      expect(await panel()).toContain('确认获取')
      add.open()
      expect(add.input).toEqual({ remote: '', address: '' })
    }
  })

  it('添加被拒后先等远端读回，快速改填地址不能在旧清单上预检或丢失新输入', async () => {
    /** 后续跟踪查询刻意晚于工作树读回，重现系统 Git 较忙时的响应顺序。 */
    let released!: () => void
    /** 第一次写入因其他客户端改过配置而停止，现有 origin 没有被替换。 */
    let rereading = false
    /** 重试时采用另一份合法输入，读回不能覆盖它。 */
    const retry = 'https://git.example/team/retry'
    ipc.mockImplementation(async (name, fields) => {
      if (name === 'git_tracking') {
        if (rereading) await new Promise<void>(resolve => { released = resolve })
        return { ...tracking, remotes: ['origin'] }
      }
      if (name === 'git_add_remote_preview') return {
        root: repo.root, remote: 'backup', endpoint: 'HTTPS · git.example',
        fetchSpec: '+refs/heads/*:refs/remotes/backup/*', token: '预检结果',
      }
      if (name === 'git_add_remote') {
        rereading = true
        throw new Error('配置已变化')
      }
      return respond(name, fields)
    })
    const { add, menu } = await mount('快速重试')
    add.open()
    add.input.remote = 'backup'
    add.input.address = 'https://git.example/team/first'
    await add.inspect()
    expect(add.canConfirm.value).toBe(true)
    await add.confirm()
    await settle()
    expect(menu.loading.value).toBe(true)
    expect(add.problem.value).toContain('变化')
    add.input.address = retry
    expect(add.canInspect.value).toBe(false)
    await add.inspect()
    expect(ipc.mock.calls.filter(([name]) => name === 'git_add_remote_preview')).toHaveLength(1)
    released()
    await menu.waitForTracking()
    await settle()
    expect(add.canInspect.value).toBe(true)
    expect(add.input.address).toBe(retry)
    await add.inspect()
    expect(add.canConfirm.value).toBe(true)
    expect(add.problem.value).toBe('')
    expect(ipc.mock.calls.filter(([name]) => name === 'git_add_remote')).toHaveLength(1)
  })

  it('发布预览与确认分别展示完整同名目标和可达范围，取消后等结果再读回同树和关联标签', async () => {
    simulatePublication()
    /** 原生写入暂停至测试明确返回成功，模拟受理取消时远端已接收。 */
    let finish!: () => void
    push.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(null) }))
    /** 原项目与同工作树另一个项目都持有独立草稿。 */
    const { menu, dialog, work } = await mount('发布项目')
    /** 同根目录需要读回仓库状态，其他工作树只需更新引用和历史。 */
    const peer = await mount('发布子目录')
    /** 与当前工作树路径不同的项目不能被同根写锁误锁。 */
    const linked = await mount('乙')
    work.message.value = '发布时保留'
    peer.work.message.value = '子目录草稿'
    await work.select(repo.changes[1])
    menu.open()
    await settle()
    await menu.choose('team')
    /** 两个远端的发布选择不能被获取选择填入，且两个选择器分别命名。 */
    const panel = () => renderToString(h(GitRemoteMenu, { state: menu, repository: repo, active: true, busy: false, canLink: false }))
    /** 确认没有提前开放普通推送或快进上游。 */
    const first = await panel()
    expect(first).toMatch(/link-upstream"[^>]*disabled/)
    expect(first).toContain('当前分支或环境不支持关联')
    expect(first).toContain('选择发布远端')
    expect(first).toContain('选择获取远端')
    expect(first).toMatch(/compare-publish"[^>]*disabled/)
    expect(first).not.toMatch(/预览推送|预览上游/)
    menu.choosePublish('backup')
    expect(await panel()).not.toMatch(/compare-publish"[^>]*disabled/)
    expect(menu.selected.value).toBe('team')
    /** 与真实菜单相同，在面板关闭前固定用户选择并交给预览控制器。 */
    const remote = menu.publishRemote.value
    menu.close()
    await dialog.inspect(false, 'publish', remote)
    /** 模拟工作台使用的实际 Vue 弹窗，分别检查只读、确认和写入中的按钮。 */
    const render = () => renderToString(h(GitAdvanceDialog, { state: dialog, busy: !!work.writing.value }))
    /** 首次发布不能展示全零排除项、普通推送的领先关系或推断远端状态。 */
    const readOnly = await render()
    for (const label of ['发布预览', '本地可达提交', '空树', '最终文件', '已提交.txt', '发布当前分支…']) expect(readOnly).toContain(label)
    expect(readOnly).not.toMatch(/领先|落后|本地独有|确认推送|远端没有|说明\.txt/)
    dialog.review()
    /** 二次确认再次列出分支、完整本地提交、精确目标和写入限制。 */
    const confirmation = await render()
    expect(confirmation).toContain('确认发布')
    expect(confirmation).toContain('返回预览')
    for (const html of [readOnly, confirmation]) {
      for (const label of [repo.root, repo.branch, publication.remote, publication.endpoint, publication.destination,
        publication.comparison.target, '包含本分支可达的全部历史和最终文件', '实际传输会复用已有对象',
        '只新建同名分支，远端若已存在将拒绝，成功后设置上游', '未提交']) expect(html).toContain(label)
      expect(html).not.toMatch(/00000000|上游提交|team\//)
    }
    expect(push).not.toHaveBeenCalled()
    expect(ipc).toHaveBeenCalledWith('git_publish_preview', { projectId: '发布项目', expected: repo.writeToken, remote: 'backup' })
    /** 确认发起唯一一次写入，期间不能针对同根工作树再次推送或获取。 */
    const pending = dialog.confirm()
    await settle()
    expect(work.writing.value).toBe('publish')
    expect(peer.work.peerWriting.value).toBe(true)
    expect(linked.work.peerWriting.value).toBe(false)
    expect(await render()).toContain('取消发布')
    await expect(peer.work.pushCurrent({ expected: repo.writeToken, token: '推送', operationId: '并发' })).rejects.toThrow('正在更新')
    await expect(peer.work.fetchRemote({ expected: repo.writeToken, token: '获取', remote: 'team', operationId: '并发' })).rejects.toThrow('正在更新')
    await Promise.all([dialog.cancelPush(), dialog.cancelPush()])
    /** 取消与发布命令的任务标识必须完全相同。 */
    const operationId = ipc.mock.calls.find(([name]) => name === 'git_publish_branch')?.[1].operationId
    expect(operationId).toBeTruthy()
    expect(ipc).toHaveBeenCalledWith('git_publish_branch', { projectId: '发布项目', expected: repo.writeToken,
      token: publication.token, remote: 'backup', operationId })
    expect(ipc).toHaveBeenCalledWith('git_cancel_push', { projectId: '发布项目', operationId })
    expect(ipc.mock.calls.filter(([name]) => name === 'git_cancel_push')).toHaveLength(1)
    expect(work.writing.value).toBe('publish')
    expect(await render()).toContain('远端可能已更新')
    finish()
    await pending
    await settle()
    expect(dialog.opened.value).toBe(false)
    expect(work.feedback.value?.text).toContain('backup/topic')
    expect(work.message.value).toBe('发布时保留')
    expect(peer.work.message.value).toBe('子目录草稿')
    expect(work.selected.value?.layer).toBe('unstaged')
    expect(work.diff.value?.content).toBe('+unstaged')
    for (const tab of [work, peer.work, linked.work]) expect(tab.historyRevision.value).toBe(1)
    for (const state of [menu, peer.menu]) {
      expect(state.tracking.value?.upstream).toBe('backup/topic')
      expect(state.publishRemotes.value).toEqual([])
    }
    expect(ipc.mock.calls.some(([name]) => ['git_push_current', 'git_fetch_remote', 'git_fast_forward'].includes(name))).toBe(false)
    expect(push).toHaveBeenCalledOnce()
  })

  it.each(['跟踪警告', '已存在', '结果不明'])('首次发布返回%s时原样呈现，失败可重新预览且不自动执行其他操作', async result => {
    simulatePublication()
    /** 非空成功返回已经有说明，拒绝与结果不明则通过异常交付。 */
    const message = result === '跟踪警告' ? '发布已成功，但未能设置本地跟踪。'
      : result === '已存在' ? '远端同名分支已存在，未发布。' : '发布结果不明，远端可能已更新。'
    if (result === '跟踪警告') push.mockResolvedValueOnce(message)
    else push.mockRejectedValueOnce(result === '已存在' ? message : new Error(message))
    /** 覆盖真实工作台刷新与远端面板异步读取之间的顺序。 */
    const { work, dialog, menu } = await mount('发布结果')
    await dialog.inspect(false, 'publish', 'backup')
    dialog.review()
    await dialog.confirm()
    await settle()
    expect(work.feedback.value?.text).toBe(message)
    expect(work.historyRevision.value).toBe(1)
    expect(menu.tracking.value?.state).toBe('none')
    expect(dialog.preview.value).toBeNull()
    if (result === '跟踪警告') {
      expect(work.feedback.value).toEqual({ text: message, error: false, warning: true })
      expect(dialog.opened.value).toBe(false)
    } else {
      expect(work.feedback.value?.error).toBe(true)
      expect(dialog.problem.value).toBe(message)
      expect(dialog.opened.value).toBe(true)
      await dialog.inspect(true)
      expect(dialog.canPublish.value).toBe(true)
      expect(dialog.confirming.value).toBe(false)
      await dialog.confirm()
    }
    expect(ipc.mock.calls.filter(([name]) => name === 'git_publish_preview')).toHaveLength(result === '跟踪警告' ? 1 : 2)
    expect(ipc.mock.calls.some(([name]) => ['git_push_current', 'git_fetch_remote', 'git_fast_forward'].includes(name))).toBe(false)
    expect(push).toHaveBeenCalledOnce()
  })

  it('菜单可直接预览推送，改选获取远端不改变推送范围，确认前能看到完整目标与两个 OID', async () => {
    /** 渲染菜单与弹窗的真实 Vue 模板，确保只读的预览与二次确认没有混用标题或操作。 */
    const { menu, dialog } = await mount('甲')
    menu.open()
    await settle()
    await menu.choose('backup')
    /** 仅在有效的远端上游下提供推送入口。 */
    const panel = () => renderToString(h(GitRemoteMenu, { state: menu, repository: repo, active: true, busy: false, canLink: false }))
    /** 保留云图标面板既有的上游预览与获取选择器。 */
    const actions = await panel()
    for (const text of ['预览推送', '预览上游', '选择获取远端', '确认获取']) expect(actions).toContain(text)
    expect(menu.selected.value).toBe('backup')
    menu.close()
    await dialog.inspect(false, 'push')
    /** 同一弹窗在一次预览中展示两个步骤，底层数据始终不变。 */
    const render = () => renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))
    /** 整批预览要显示提交过的文件，不能把同名的工作区改动当成推送内容。 */
    const first = await render()
    expect(first).toContain('推送当前分支…')
    expect(first).toContain('已提交.txt')
    expect(first).not.toContain('确认快进')
    dialog.review()
    /** 确认内容保留完整路径、真实目标引用和两个完整对象标识。 */
    const confirmation = await render()
    for (const text of ['确认推送', repo.root, repo.branch, preview.remote, preview.endpoint, preview.destination,
      preview.comparison.head, preview.comparison.target, '未提交']) expect(confirmation).toContain(text)
    expect(confirmation).not.toContain('backup')
    expect(ipc).toHaveBeenCalledWith('git_push_preview', { projectId: '甲', expected: repo.writeToken })
    expect(push).not.toHaveBeenCalled()
    dialog.close()
    menu.open()
    await settle()
    menu.tracking.value = { ...tracking, state: 'none', upstream: null, upstreamRemote: null }
    expect(await panel()).not.toContain('预览推送')
    menu.tracking.value = { ...tracking, upstream: '本地上游', upstreamRemote: '.' }
    expect(await panel()).toContain('没有可推送的远端目标')
    expect(await panel()).not.toContain('预览推送')
  })

  it.each([
    ['advance', '远端上游'], ['push', '远端上游'], ['advance', '本地上游'],
  ] as const)('分叉从 %s 预览进入，%s 的两侧共用可核对的完整端点且不出现写入口', async (mode, source) => {
    /** 无远端的本地跟踪分支只开放上游预览，仍然能够查看本地独有提交。 */
    const localOnly = source === '本地上游'
    /** 两侧与基点均为完整 SHA-256，第二个父节点与三者都不同。 */
    const local = { ...preview.comparison, base: 'c'.repeat(64) }
    /** 原生预检交换端点并单独签发上游范围，切换时不触发另一个预检。 */
    const upstream = { head: local.target, target: local.head, base: local.base, version: '上游范围' }
    /** 单次提交的比较基准不能替换弹窗上方的分叉基点。 */
    const second = 'd'.repeat(64)
    /** 按侧返回不同的文件和提交标题，错误复用同一路径时也会被调用参数断言捕获。 */
    const nameOf = (range: IncomingComparison) => range.target === local.target ? '本地' : '上游'
    /** 入口与浏览方向相互独立，模拟进入预览前的本机跟踪关系。 */
    const relation = { ...tracking, behind: 1, ...(localOnly ? { upstream: 'integration', upstreamRemote: '.', remotes: [] } : {}) }
    ipc.mockImplementation(async (name, fields) => {
      if (name === 'git_tracking') return relation
      if (name === 'git_advance_preview' || name === 'git_push_preview') {
        /** 故意携带令牌，界面仍应从分叉计数得出只读结论。 */
        const fromPush = name === 'git_push_preview'
        return { ...(fromPush ? preview : {}), ...relation, token: '无效令牌', blockedReason: null,
          comparison: fromPush ? local : upstream, reverse: fromPush ? upstream : local }
      }
      /** 仅整批查询携带比较范围。 */
      const range = fields.comparison as IncomingComparison
      if (name === 'git_incoming_page') return { hasMore: false, commits: [
        { oid: range.target, author: '甲', subject: nameOf(range) + '独有改动', parents: [local.base, second], date: '' },
      ] }
      if (name === 'git_incoming_files') return [{ path: nameOf(range) + '文件.txt', originalPath: '旧名.txt', status: 'R' }]
      if (name === 'git_commit_detail') return { ...fields, message: '选中第二个父提交', parents: [local.base, second], files: [] }
      return respond(name, fields)
    })
    /** 菜单与弹窗共用真实工作台控制器，只有 IPC 被替换。 */
    const { menu, dialog } = await mount('分叉')
    menu.open()
    await settle()
    /** 没有远端时也应有可点击的上游入口，推送仍由真正的远端映射决定。 */
    const panel = await renderToString(h(GitRemoteMenu, { state: menu, repository: repo, active: true, busy: false, canLink: false }))
    expect(panel).toContain('预览上游')
    expect(panel).not.toMatch(/compare-upstream"[^>]*disabled/)
    expect(panel.includes('预览推送')).toBe(!localOnly)
    expect(panel.includes('确认获取')).toBe(!localOnly)
    menu.close()
    ipc.mockClear()
    await dialog.inspect(false, mode)
    /** 每次重新渲染真实模板，核对所选方向、完整端点和禁写状态。 */
    const render = () => renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))
    expect(await render()).toContain(mode === 'push' ? '本地独有改动' : '上游独有改动')
    for (const side of ['local', 'upstream'] as const) {
      await dialog.switchSide(side)
      /** 对照后端预检给出的真实方向，不能沿用另一个入口的数据。 */
      const range = side === 'local' ? local : upstream
      /** 选中侧与文件列表必须同步，未选方向的提交不可混入。 */
      const summary = await render()
      expect(summary).toContain('选择独有历史')
      expect(summary.includes('合并预检')).toBe(mode === 'advance')
      expect(summary).toMatch(new RegExp('side-' + side + '[^>]*aria-pressed="true"'))
      expect(summary).toContain(nameOf(range) + '独有提交')
      expect(summary).toContain('旧名.txt → ' + nameOf(range) + '文件.txt')
      expect(summary).not.toContain(side === 'local' ? '上游独有改动' : '本地独有改动')
      await dialog.commit.selectCommit(dialog.commits.value[0], second)
      /** 第二个父节点只影响文件区，分叉的三个完整标识仍须在页面正文中可见。 */
      const detail = await render()
      for (const oid of [local.head, local.target, local.base]) expect(detail).toContain('>' + oid + '</code>')
      expect(detail).toContain('选中第二个父提交')
      expect(detail).toContain(second + ' → ' + range.target)
      expect(detail).toContain('不预测冲突')
      expect(detail).not.toMatch(/快进当前分支|推送当前分支|确认推送|确认快进|确认后将|请先整合|无效令牌/)
      dialog.review()
      await dialog.confirm()
    }
    expect(ipc.mock.calls.filter(([name]) => name.endsWith('_preview'))).toHaveLength(1)
    expect(ipc.mock.calls.every(([name]) => ['git_' + mode + '_preview', 'git_incoming_page', 'git_incoming_files', 'git_commit_detail'].includes(name))).toBe(true)
  })

  it.each(['成功', '警告', '拒绝', '回执异常'])('上游普通合并%s只写一次，保留草稿并刷新同树、后台和关联标签', async result => {
    /** 主方向携带跟踪版本，浏览本地侧时不得改发反向比较。 */
    const comparison = { ...preview.comparison, base: 'c'.repeat(64), mergeVersion: '跟踪映射' }
    const reverse = { head: comparison.target, target: comparison.head, base: comparison.base, version: '反向' }
    /** 标题和身份均由后端固定，与工作台草稿不同。 */
    const confirmation = { token: '合并专用', author: '甲 <a@example.org>', committer: '乙 <b@example.org>', message: '合并固定上游' }
    const commit = 'd'.repeat(64)
    /** 延迟原生命令完成，同一时间模拟重复点击、取消和其他标签写入。 */
    let finish!: () => void
    const pending = new Promise<void>(resolve => { finish = resolve })
    ipc.mockImplementation(async (name, fields) => {
      if (name === 'git_repository' && fields.projectId !== '乙') return { ...repo, changes: [], writeToken: synchronized ? '读回版本' : repo.writeToken }
      if (name === 'git_advance_preview') return { ...tracking, behind: 1, comparison, reverse, token: null, blockedReason: '双方已分叉，不能快进' }
      if (name === 'git_incoming_page') return { commits: [{ oid: (fields.comparison as IncomingComparison).target }], hasMore: false }
      if (name === 'git_merge_preview') return {
        ...tracking, ...comparison, outcome: 'clean', paths: ['净变化.txt'], truncated: false, reason: null, confirmation,
      }
      if (name === 'git_merge_apply') {
        await pending
        synchronized = true
        if (result === '拒绝') throw new Error('合并时上游已变化')
        if (result === '回执异常') return { commit: '短标识', warning: null }
        return { commit, warning: result === '警告' ? '备份尚未清理。' : null }
      }
      return respond(name, fields)
    })
    const { work, dialog } = await mount('合并')
    const peer = await mount('同树')
    const hidden = await mount('后台')
    const linked = await mount('乙')
    hidden.active.value = false
    work.message.value = '保留本地草稿'
    peer.work.message.value = '另一份草稿'
    await dialog.inspect()
    await dialog.switchSide('local')
    await dialog.checkMerge()
    const render = () => renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))
    expect(await render()).toContain('merge-review')
    await dialog.confirm()
    dialog.review()
    const html = await render()
    for (const text of ['确认创建合并提交', '不会推送', '净变化.txt', '合并固定上游', repo.root, tracking.upstream!,
      repo.branch, comparison.head, comparison.target, '甲 &lt;a@example.org&gt;', '乙 &lt;b@example.org&gt;']) expect(html).toContain(text)
    expect(html).not.toMatch(/合并专用|确认快进|确认推送|保留本地草稿|已提交.txt/)
    dialog.back()
    expect(dialog.canMerge.value).toBe(true)
    expect(ipc.mock.calls.some(([name]) => name === 'git_merge_apply')).toBe(false)
    dialog.review()
    const writing = dialog.confirm()
    await dialog.confirm()
    dialog.back()
    dialog.dismissMerge()
    dialog.close()
    expect(dialog.applying.value).toBe(true)
    expect(await render()).toContain('正在复核并创建本地合并提交')
    await expect(peer.work.fastForward({ expected: repo.writeToken, token: '其他令牌', target: comparison.target })).rejects.toThrow('正在更新')
    finish()
    await writing
    await settle()
    await dialog.confirm()
    expect(ipc.mock.calls.filter(([name]) => ['git_merge_apply', 'git_fast_forward', 'git_push_current', 'git_publish_branch'].includes(name)))
      .toEqual([['git_merge_apply', { projectId: '合并', expected: repo.writeToken, comparison, token: confirmation.token }]])
    expect(dialog.mergePanel.value).toBeNull()
    for (const tab of [work, peer.work, hidden.work]) expect(tab.repository.value?.writeToken).toBe('读回版本')
    for (const tab of [work, peer.work, hidden.work, linked.work]) expect(tab.historyRevision.value).toBe(1)
    expect(work.message.value).toBe('保留本地草稿')
    expect(peer.work.message.value).toBe('另一份草稿')
    if (result === '成功' || result === '警告') {
      expect(dialog.opened.value).toBe(false)
      expect(work.feedback.value?.text).toContain(commit)
      expect(work.feedback.value?.error).toBe(false)
      if (result === '警告') {
        expect(work.feedback.value?.warning).toBe(true)
        expect(work.feedback.value?.text).toContain('备份尚未清理')
      }
    } else {
      expect(work.feedback.value?.error).toBe(true)
      expect(dialog.problem.value).toContain(result === '拒绝' ? '合并时上游已变化' : '回执不完整')
    }
    if (result !== '成功') expect(work.feedback.value?.text).toContain('不要直接重试')
  })

  it('分叉没有唯一共同祖先时两侧都不展示整批比较，读单次提交时仍能看到两个端点', async () => {
    /** 上游与本地范围共享无法确定的基点，独有历史分别只有一条。 */
    const local = { ...preview.comparison, base: null }
    /** 只换端点与只读版本，不能自行选择某个父节点充当共同祖先。 */
    const upstream = { head: local.target, target: local.head, base: null, version: '另一侧' }
    /** 两侧沿用同一个只读预检，不能另外发起整树查询。 */
    const { dialog } = await mount('无唯一基点')
    ipc.mockClear()
    ipc.mockImplementation(async (name, fields) => {
      if (name === 'git_push_preview') return { ...preview, behind: 1, comparison: local, reverse: upstream, token: null }
      if (name === 'git_incoming_page') return { commits: [
        { oid: (fields.comparison as IncomingComparison).target, subject: '独有根提交', parents: [], date: '', author: '甲' },
      ], hasMore: false }
      if (name === 'git_commit_detail') return { ...fields, message: '根提交说明', parents: [],
        files: [{ path: '首次新增.txt', originalPath: null, status: 'A' }] }
      throw new Error('不应调用 ' + name)
    })
    await dialog.inspect(false, 'push')
    for (const side of ['local', 'upstream'] as const) {
      await dialog.switchSide(side)
      /** 未选提交时仅显示逐条浏览指引，不暗示整批文件为零。 */
      const summary = await renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))
      expect(summary).toContain('没有唯一的共同祖先')
      expect(summary).not.toMatch(/全部变化|从共同祖先比较|两端文件内容一致|推送当前分支/)
      await dialog.commit.selectCommit(dialog.commits.value[0])
      /** 无父提交的根节点可对空树比较，分叉本身仍没有唯一基点。 */
      const detail = await renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))
      for (const text of ['无法确定唯一的共同祖先', local.head, local.target, '空树 →', '首次新增.txt']) expect(detail).toContain(text)
    }
    expect(ipc.mock.calls.map(([name]) => name)).toEqual([
      'git_push_preview', 'git_incoming_page', 'git_commit_detail', 'git_incoming_page', 'git_commit_detail',
    ])
  })

  it('从推送切回上游时恢复原来的提交标签、文件区和快进确认入口', async () => {
    /** 推送关闭后复用原弹窗，不能残留远端目标、确认内容或推送按钮。 */
    const { dialog } = await mount('切换方向')
    await dialog.inspect(false, 'push')
    dialog.close()
    /** 另一次预览中本地只落后一个提交，使用上游独有历史。 */
    ipc.mockImplementationOnce(async () => ({
      root: repo.root, branch: repo.branch, upstream: preview.upstream, ahead: 0, behind: 1,
      token: '快进版本', blockedReason: null, comparison: preview.comparison,
    }))
    await dialog.inspect()
    /** 用原有桌面选择器核对共享视图的上游方向与操作。 */
    const html = await renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))
    for (const text of ['上游预览', '上游独有提交', '上游文件变化', '快进当前分支…']) expect(html).toContain(text)
    expect(html).not.toContain('合并预检')
    expect(html).not.toContain('推送当前分支')
    dialog.review()
    expect(await renderToString(h(GitAdvanceDialog, { state: dialog, busy: false }))).toContain('确认快进')
    expect(push).not.toHaveBeenCalled()
  })

  it('已受理取消仍可能成功，结束前同树写入互斥，结束后各自读回历史与跟踪且保留草稿和选择', async () => {
    /** 控制原生命令直到取消请求已受理后才返回成功。 */
    let finish!: () => void
    push.mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(null) }))
    /** 项目与子目录的文件路径相同，但当前改动层和草稿不同。 */
    const { work, dialog, menu } = await mount('甲')
    /** 模拟已打开的另一标签，检验原生写入完成通知与互斥。 */
    const peer = await mount('甲的子目录')
    work.message.value = '主项目草稿'
    peer.work.message.value = '子目录草稿'
    await work.select(repo.changes[1])
    await peer.work.select(repo.changes[0])
    await dialog.inspect(false, 'push')
    dialog.review()
    /** 发起后不等待，先核对真实工作台与按钮的忙碌状态。 */
    const pending = dialog.confirm()
    await settle()
    expect(work.writing.value).toBe('push')
    expect(peer.work.peerWriting.value).toBe(true)
    await peer.work.toggleStaged(peer.work.repository.value!.changes[0])
    await expect(peer.work.fetchRemote({ expected: repo.writeToken, token: '获取令牌', remote: 'team', operationId: '另一任务' }))
      .rejects.toThrow('正在更新')
    await work.synchronize()
    await dialog.confirm()
    /** 取消入口和远端可能已经更新的风险提示必须同时可见。 */
    const progress = await renderToString(h(GitAdvanceDialog, { state: dialog, busy: true }))
    expect(progress).toContain('取消推送')
    expect(progress).toContain('远端可能已更新')
    await dialog.cancelPush()
    /** 从实际 IPC 参数验证取消始终绑定已发出的唯一任务。 */
    const operationId = ipc.mock.calls.find(([name]) => name === 'git_push_current')?.[1].operationId
    expect(operationId).toBeTruthy()
    expect(ipc).toHaveBeenCalledWith('git_cancel_push', { projectId: '甲', operationId })
    expect(work.writing.value).toBe('push')
    expect(push).toHaveBeenCalledOnce()
    expect(ipc.mock.calls.some(([name]) => name === 'git_set_staged' || name === 'git_fetch_remote')).toBe(false)
    finish()
    await pending
    await settle()
    expect(dialog.opened.value).toBe(false)
    expect(work.feedback.value?.error).toBe(false)
    expect(work.feedback.value?.text).toContain('推送')
    expect(work.historyRevision.value).toBe(1)
    expect(peer.work.historyRevision.value).toBe(1)
    expect(menu.tracking.value?.ahead).toBe(0)
    expect(peer.menu.tracking.value?.ahead).toBe(0)
    expect(work.message.value).toBe('主项目草稿')
    expect(peer.work.message.value).toBe('子目录草稿')
    expect(work.selected.value?.layer).toBe('unstaged')
    expect(peer.work.selected.value?.layer).toBe('staged')
    expect(work.diff.value?.content).toBe('+unstaged')
    expect(peer.work.diff.value?.content).toBe('+staged')
    expect(peer.work.peerWriting.value).toBe(false)
  })

  it.each(['跟踪警告', '拒绝', '结果不明'])('推送返回%s后只读回本机状态，不自动获取或重新推送', async result => {
    /** 只有非空的成功返回值才代表推送成功但跟踪记录需核对，拒绝原因直接展示。 */
    const message = result === '跟踪警告' ? '本地跟踪引用未更新。'
      : result === '拒绝' ? '上游提交已变化，请重新预览。' : '远端结果不明，可能已更新。请先获取核对。'
    if (result === '跟踪警告') push.mockResolvedValueOnce(message)
    else push.mockRejectedValueOnce(message)
    /** 真实组合逻辑在三种状态下都要读回当前仓库和历史。 */
    const { work, dialog, menu } = await mount('推送结果')
    await dialog.inspect(false, 'push')
    dialog.review()
    await dialog.confirm()
    await settle()
    expect(work.feedback.value?.text).toContain(message)
    if (result === '跟踪警告') {
      expect(work.feedback.value?.text).toContain('推送成功')
      expect(work.feedback.value).toMatchObject({ error: false, warning: true })
      expect(dialog.opened.value).toBe(false)
    } else {
      expect(work.feedback.value).toEqual({ text: message, error: true })
      expect(dialog.problem.value).toBe(message)
      expect(dialog.opened.value).toBe(true)
    }
    expect(work.historyRevision.value).toBe(1)
    expect(menu.tracking.value?.ahead).toBe(1)
    expect(ipc.mock.calls.filter(([name]) => name === 'git_tracking')).toHaveLength(2)
    expect(ipc.mock.calls.filter(([name]) => name === 'git_repository')).toHaveLength(2)
    expect(ipc.mock.calls.some(([name]) => name === 'git_fetch_remote')).toBe(false)
    expect(dialog.preview.value).toBeNull()
    await dialog.confirm()
    expect(push).toHaveBeenCalledOnce()
  })

  it('窗口激活时同步撤销旧确认，旧索引、缺失任务标识或后台调用无法写入', async () => {
    /** 令牌未变时，窗口激活也可能发现本地跟踪引用已经更新。 */
    const { work, dialog, active } = await mount('过期')
    await dialog.inspect(false, 'push')
    dialog.review()
    /** 窗口取得焦点时工作台走同一同步入口。 */
    const refreshing = work.synchronize()
    await dialog.confirm()
    await refreshing
    expect(dialog.confirming.value).toBe(false)
    expect(dialog.problem.value).toContain('重新预览')
    /** 即使绕过面板，工作台也不接受无效或后台标签的写入请求。 */
    const request = { expected: repo.writeToken, token: '版本', operationId: '未发出的操作' }
    await expect(work.pushCurrent({ ...request, expected: '其他版本' })).rejects.toThrow('变化')
    await expect(work.pushCurrent({ ...request, operationId: '' })).rejects.toThrow('标识')
    active.value = false
    await expect(work.pushCurrent(request)).rejects.toThrow('变化')
    expect(push).not.toHaveBeenCalled()
  })

  it('推送中切换到其他工作树，迟到的拒绝只在重新打开原项目和路径时显示', async () => {
    /** 复现原生推送返回时使用者已切换仓库的情况。 */
    let refuse!: (message: string) => void
    push.mockImplementationOnce(() => new Promise((_, reject) => { refuse = reject }))
    /** 两个项目复用同一工作台实例，项目标识和路径共同决定草稿与反馈的归属。 */
    const { work, dialog, project } = await mount('原项目')
    work.message.value = '原项目说明'
    await dialog.inspect(false, 'push')
    dialog.review()
    /** 冻结第一次推送，切仓时不允许自动联网或对新项目发出取消。 */
    const pending = dialog.confirm()
    await settle()
    project.value = { id: '乙', path: 'D:/其他工作树' }
    await work.open(project.value.id, project.value.path)
    work.message.value = '另一项目说明'
    refuse('远端结果不明，请先核对。')
    await pending
    expect(work.feedback.value).toBeNull()
    expect(work.message.value).toBe('另一项目说明')
    expect(dialog.opened.value).toBe(false)
    expect(ipc.mock.calls.some(([name]) => name === 'git_cancel_push')).toBe(false)
    project.value = { id: '原项目', path: repo.root }
    await work.open(project.value.id, project.value.path)
    expect(work.feedback.value?.text).toBe('远端结果不明，请先核对。')
    expect(work.message.value).toBe('原项目说明')
    expect(push).toHaveBeenCalledOnce()
  })
})
