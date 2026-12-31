import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { effectScope, nextTick, ref, type EffectScope } from 'vue'
import { invoke } from '@tauri-apps/api/core'
import type { GitRepository } from '@/lib/git'
import type { AddRemotePreview, AddRemoteRequest, EditRemotePreview } from '@/lib/gitAddRemote'
import { useGitAddRemote } from './useGitAddRemote'

/** 模拟预检桥接；最终写入只经过测试注入的工作台函数，不启动 Git 或接触磁盘。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))

/** 虚构的地址有私有路径，便于检查摘要与异常是否意外泄露输入。 */
const address = 'git@git.example.invalid:私有路径/样例.git'
/** 预检结果与标签的工作树对应，不依赖本地分支存在或初次提交已完成。 */
const checked: AddRemotePreview = {
  root: 'D:/工作树', remote: 'origin', endpoint: 'SSH · git.example.invalid',
  fetchSpec: '+refs/heads/*:refs/remotes/origin/*', token: '确认甲',
}
/** 使用与默认名称不同的既有远端，确保不会把目标改回 origin。 */
const edited: EditRemotePreview = {
  root: checked.root, remote: '备份', previousEndpoint: 'HTTPS · old.invalid', endpoint: checked.endpoint, token: '编辑确认',
}
/** 每次构造的工作台均独占一个侦听作用域，避免模拟窗口事件跨测试传播。 */
const scopes: EffectScope[] = []

/** 控制预览和写入的完成顺序，断言不依赖定时器或真实网络延迟。 */
function delayed<T>() {
  /** 测试主动交付本次成功结果的入口。 */
  let finish!: (result: T) => void
  /** 测试主动模拟本次异步失败的入口。 */
  let fail!: (reason: unknown) => void
  /** 暂时保持未完成，让测试可在其间切换标签或刷新仓库。 */
  const promise = new Promise<T>((resolve, reject) => { finish = resolve; fail = reject })
  return { finish, fail, promise }
}

/** 使用真实响应式引用模拟工作台的互斥、刷新和项目切换，所有用例均从未打开状态开始。 */
function workbench(headState: GitRepository['headState'] = 'branch') {
  /** 便于模拟工作台切换项目和离开前台。 */
  const id = ref('甲')
  /** 前台标志与当前仓库是否仍存在相互独立。 */
  const active = ref(true)
  /** 工作树读回时可替换整个对象，也可模拟字段的原地更新。 */
  const repository = ref<GitRepository | null>({
    root: checked.root, headState, branch: headState === 'detached' ? 'abc1234' : 'main', changes: [], writeToken: '版本甲',
  })
  /** 本地引用版本可在工作树版本不变时单独更新。 */
  const revision = ref(1)
  /** 覆盖工作台忙碌和同一仓库另一标签写入的情形。 */
  const updating = ref(false)
  /** 可通过原地追加名称来模拟另一个工作树刚保存的配置。 */
  const remotes = ref<string[]>([])
  /** 仓库快照可能先于远端清单就绪，在此期间不能预览或确认。 */
  const readingRemotes = ref(false)
  /** 工作台接收完整请求，但测试不实际向桌面端写入。 */
  const addRemote = vi.fn<(request: AddRemoteRequest) => Promise<void>>().mockResolvedValue(undefined)
  /** 只允许同一标签的退出事件恢复原有入口焦点。 */
  const restoreFocus = vi.fn()
  /** 作用域停止等同于工作台组件被卸载。 */
  const scope = effectScope()
  scopes.push(scope)
  /** 直接走正式控制器，避免把待校验的业务逻辑放入模拟实现。 */
  const state = scope.run(() => useGitAddRemote({
    projectId: () => id.value, active: () => active.value, repository, revision, updating, remotes, readingRemotes, addRemote, restoreFocus,
  }))!
  return { state, id, active, repository, revision, updating, remotes, readingRemotes, addRemote, restoreFocus, scope }
}

/** 用固定样本进入独立确认页，明确预检本身尚未触发任何写入。 */
async function reviewed(headState: GitRepository['headState'] = 'branch') {
  /** 本轮只有 origin 一个待添加名称。 */
  const sample = workbench(headState)
  sample.state.open()
  sample.state.input.address = address
  vi.mocked(invoke).mockResolvedValueOnce(checked)
  await sample.state.inspect()
  expect(sample.state.canConfirm.value).toBe(true)
  expect(sample.addRemote).not.toHaveBeenCalled()
  return sample
}

beforeEach(() => { vi.resetAllMocks() })

afterEach(() => {
  for (const scope of scopes.splice(0)) scope.stop()
  vi.unstubAllGlobals()
})

describe('新增名称与可操作条件', () => {
  it('禁止在后台、读回期间和仓库缺失时打开，不能借空版本发起预检', async () => {
    /** 保留最初的仓库，逐项切换互斥条件，避免前一次失败造成假阳性。 */
    const { state, repository, updating, active, addRemote } = workbench()
    active.value = false
    state.open()
    expect(state.opened.value).toBe(false)
    active.value = true
    updating.value = true
    state.open()
    expect(state.opened.value).toBe(false)
    updating.value = false
    /** 重新出现时没有可核对的工作树版本。 */
    const repo = repository.value!
    repository.value = null
    state.open()
    expect(state.opened.value).toBe(false)
    repository.value = { ...repo, writeToken: '' }
    state.open()
    state.input.address = address
    await state.inspect()
    await state.confirm()
    expect(state.canInspect.value).toBe(false)
    expect(invoke).not.toHaveBeenCalled()
    expect(addRemote).not.toHaveBeenCalled()
  })

  it('已有 origin 时不预填，单级规则、大小写重名和非法地址均在本机预检前拦截', async () => {
    /** 既有名称不区分大小写，用户仍可另取中文名称。 */
    const { state, remotes } = workbench()
    remotes.value = ['Origin', '备份_A', 'upstream/legacy']
    state.open()
    expect(state.originTaken.value).toBe(true)
    expect(state.input.remote).toBe('')
    state.input.address = address
    for (const name of ['', 'ORIGIN', '备份_a', 'UPSTREAM', '-a', '.a', 'a..b', 'a.lock', 'a.', 'a/b', 'a\\b', 'a b', 'a@b', 'a\n', 'a😀']) {
      state.input.remote = name
      expect(state.canInspect.value).toBe(false)
      await state.inspect()
      expect(state.problem.value).toBeTruthy()
    }
    state.input.remote = '_备份.1-new'
    expect(state.canInspect.value).toBe(true)
    state.input.address = 'https://user@example.invalid/team/repo.git'
    expect(state.addressError.value).toContain('账号')
    await state.inspect()
    expect(invoke).not.toHaveBeenCalled()
    state.close()
    remotes.value = ['其他']
    state.open()
    expect(state.input).toEqual({ remote: 'origin', address: '' })
  })

  it.each(['branch', 'unborn', 'detached'] as const)('%s 均可预检并在独立确认后向工作台提交原值', async head => {
    /** 不要求普通分支、上游关系或首次提交。 */
    const { state, addRemote, restoreFocus } = await reviewed(head)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_add_remote_preview', {
      projectId: '甲', expected: '版本甲', remote: 'origin', address,
    })
    expect(state.preview.value).toEqual({
      root: checked.root, remote: checked.remote, endpoint: checked.endpoint, fetchSpec: checked.fetchSpec,
    })
    await state.confirm()
    expect(addRemote).toHaveBeenCalledExactlyOnceWith({ expected: '版本甲', remote: 'origin', address, token: checked.token })
    expect(state.opened.value).toBe(false)
    expect(state.input.address).toBe('')
    expect(state.preview.value).toBeNull()
    state.restoreFocus()
    state.restoreFocus()
    expect(restoreFocus).toHaveBeenCalledOnce()
  })
})

describe('只修改所选远端的地址', () => {
  it('仅明确确认后提交一次编辑请求，关闭后无参重新打开仍为新增', async () => {
    /** 在分离 HEAD 上选择已有远端，预检前没有任何旧地址读取。 */
    const { state, remotes, addRemote } = workbench('detached')
    remotes.value = ['origin', edited.remote]
    state.open(edited.remote)
    expect(state.input).toEqual({ remote: edited.remote, address: '' })
    expect(state.editing.value).toBe(true)
    expect(state.canInspect.value).toBe(false)
    expect(invoke).not.toHaveBeenCalled()
    state.input.address = address
    vi.mocked(invoke).mockResolvedValueOnce({ ...edited, previousAddress: '不应显示' })
    await state.inspect()
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_preview_edit_remote', {
      projectId: '甲', expected: '版本甲', remote: edited.remote, address,
    })
    expect(state.preview.value).toEqual({
      root: checked.root, remote: edited.remote, endpoint: checked.endpoint, previousEndpoint: edited.previousEndpoint,
    })
    expect(state.canConfirm.value).toBe(true)
    expect(addRemote).not.toHaveBeenCalled()
    await Promise.all([state.confirm(), state.confirm()])
    expect(addRemote).toHaveBeenCalledExactlyOnceWith({
      edit: true, expected: '版本甲', remote: edited.remote, address, token: edited.token,
    })
    state.open()
    expect(state.editing.value).toBe(false)
    expect(state.input).toEqual({ remote: '', address: '' })
  })

  it('远端不存在、仅大小写匹配、引用重叠和替换只读名称均不能发起任何命令', async () => {
    /** 即使绕开组件直接修改响应式输入，也不能改选另一个有效远端。 */
    const { state, remotes, addRemote } = workbench()
    state.open('')
    expect(state.opened.value).toBe(false)
    remotes.value = ['origin', 'backup']
    state.open('origin')
    state.input.address = address
    state.input.remote = 'backup'
    await state.inspect()
    expect(state.canInspect.value).toBe(false)
    state.input.remote = 'origin'
    for (const names of [[], ['ORIGIN'], ['origin', 'ORIGIN'], ['origin', 'origin/sub']]) {
      remotes.value = names
      expect(state.canInspect.value).toBe(false)
      await state.inspect()
      await state.confirm()
      expect(state.nameError.value).toBeTruthy()
    }
    expect(invoke).not.toHaveBeenCalled()
    expect(addRemote).not.toHaveBeenCalled()
  })

  it('清单重读撤销在途预检，目标删除后再出现也不能复用已显示的确认', async () => {
    /** 两轮预检使用同一个目标，模拟工作台重新读取同一份远端清单。 */
    const { state, remotes, readingRemotes, addRemote } = workbench()
    remotes.value = [edited.remote]
    state.open(edited.remote)
    state.input.address = address
    const pending = delayed<EditRemotePreview>()
    vi.mocked(invoke).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(edited)
    const old = state.inspect()
    readingRemotes.value = true
    expect(state.canInspect.value).toBe(false)
    readingRemotes.value = false
    pending.finish(edited)
    await old
    expect(state.preview.value).toBeNull()
    await state.inspect()
    expect(state.canConfirm.value).toBe(true)
    remotes.value = []
    remotes.value = [edited.remote]
    await state.confirm()
    expect(state.preview.value).toBeNull()
    expect(addRemote).not.toHaveBeenCalled()
  })

  it('编辑预检被拒时保留目标，写入过期后销毁令牌与地址，提示不会变成新增指引', async () => {
    /** 显式模拟复杂配置、令牌过期两条互不依赖的错误路径。 */
    const { state, remotes, addRemote } = workbench()
    remotes.value = [edited.remote]
    state.open(edited.remote)
    state.input.address = address
    vi.mocked(invoke).mockRejectedValueOnce('有独立推送地址 ' + address).mockResolvedValueOnce(edited)
    await state.inspect()
    expect(state.problem.value).toContain('普通远端')
    expect(state.problem.value).not.toContain('私有路径')
    await state.inspect()
    addRemote.mockRejectedValueOnce(new Error('预检令牌已过期 ' + address))
    await state.confirm()
    expect(state.problem.value).toContain('重新预览')
    expect(state.problem.value).not.toMatch(/私有路径|添加/)
    expect(state.input).toEqual({ remote: edited.remote, address: '' })
    expect(state.preview.value).toBeNull()
    expect(state.editing.value).toBe(true)
    await state.confirm()
    expect(addRemote).toHaveBeenCalledOnce()
  })
})

describe('确认只属于本次预检及当前工作树', () => {
  it('同一时刻重复提交表单只检查一次，迟到结果不能恢复关闭后重新打开的确认', async () => {
    /** 先完成后一次预检，再交付第一次响应，模拟快速重开和乱序回执。 */
    const { state, addRemote, restoreFocus } = workbench()
    /** 第一次预检仍在等待，本轮即使回车或误调用确认也无法写入。 */
    const pending = delayed<AddRemotePreview>()
    vi.mocked(invoke).mockReturnValueOnce(pending.promise).mockResolvedValueOnce({ ...checked, token: '确认乙' })
    state.open()
    state.input.address = address
    /** 第一次预检尚未完成，不等待直接模拟连续交互。 */
    const old = state.inspect()
    await state.inspect()
    await state.confirm()
    expect(state.phase.value).toBe('checking')
    expect(invoke).toHaveBeenCalledOnce()
    state.close()
    expect(state.input.address).toBe('')
    state.open()
    state.restoreFocus()
    expect(restoreFocus).not.toHaveBeenCalled()
    state.input.address = address
    await state.inspect()
    pending.finish(checked)
    await old
    await state.confirm()
    expect(addRemote).toHaveBeenCalledExactlyOnceWith({ expected: '版本甲', remote: 'origin', address, token: '确认乙' })
  })

  it('返回后保留编辑值并丢弃令牌，预检失败、根目录不符均不得恢复旧确认', async () => {
    /** 同一份输入依次经过撤销、预检拒绝及错误仓库响应。 */
    const { state, addRemote } = await reviewed()
    state.back()
    expect(state.input.address).toBe(address)
    expect(state.preview.value).toBeNull()
    await state.confirm()
    vi.mocked(invoke).mockRejectedValueOnce('地址重写 ' + address).mockResolvedValueOnce({ ...checked, root: 'D:/其他项目' })
    await state.inspect()
    expect(state.problem.value).toContain('重写')
    expect(state.problem.value).not.toContain('私有路径')
    await state.inspect()
    expect(state.problem.value).toContain('重新预览')
    await state.confirm()
    expect(addRemote).not.toHaveBeenCalled()
  })

  it.each(['引用刷新', '同值重读', '工作树版本', '分支变更', '其他写入', '远端重名', '改名', '修改地址'])('%s 立即撤销确认，即使同一事件内恢复原值', async change => {
    /** 不等待 Vue 下一帧，专门防止旧按钮在 DOM 更新前仍可写入。 */
    const { state, repository, updating, revision, remotes, addRemote } = await reviewed()
    switch (change) {
      case '引用刷新': revision.value++; revision.value--; break
      case '同值重读': repository.value = { ...repository.value! }; break
      case '工作树版本': repository.value!.writeToken = '版本乙'; repository.value!.writeToken = '版本甲'; break
      case '分支变更': repository.value!.headState = 'detached'; repository.value!.headState = 'branch'; break
      case '其他写入': updating.value = true; updating.value = false; break
      case '远端重名': remotes.value.push('ORIGIN'); remotes.value.pop(); break
      case '改名': state.input.remote = 'backup'; state.input.remote = 'origin'; break
      case '修改地址': state.input.address = 'D:/备用样本'; state.input.address = address; break
    }
    expect(state.preview.value).toBeNull()
    expect(state.canConfirm.value).toBe(false)
    await state.confirm()
    expect(addRemote).not.toHaveBeenCalled()
  })

  it('失焦撤销在途预检，页面隐藏撤销已展示的确认，卸载清空输入并释放事件监听', async () => {
    /** 模拟窗口焦点和页面可见性事件，不需要桌面应用或真实浏览器凭据。 */
    const page = Object.assign(new EventTarget(), { hidden: false })
    /** 监听器释放必须使用当初注册的事件处理函数。 */
    const host = new EventTarget()
    vi.stubGlobal('window', host)
    vi.stubGlobal('document', page)
    /** 记录卸载时的监听器移除行为。 */
    const remove = vi.spyOn(host, 'removeEventListener')
    /** 此处先发起一次等待中的预检。 */
    const pending = delayed<AddRemotePreview>()
    vi.mocked(invoke).mockReturnValueOnce(pending.promise).mockResolvedValueOnce(checked)
    /** 事件直接交给控制器注册的监听器处理。 */
    const { state, addRemote, scope } = workbench()
    state.open()
    state.input.address = address
    /** 等待窗口失焦后才交付本次预览结果。 */
    const first = state.inspect()
    host.dispatchEvent(new Event('blur'))
    pending.finish(checked)
    await first
    expect(state.problem.value).toContain('重新预览')
    await state.confirm()
    await state.inspect()
    expect(state.canConfirm.value).toBe(true)
    page.hidden = true
    page.dispatchEvent(new Event('visibilitychange'))
    await state.confirm()
    expect(state.preview.value).toBeNull()
    scope.stop()
    expect(state.input.address).toBe('')
    expect(remove).toHaveBeenCalledWith('blur', expect.any(Function))
    expect(addRemote).not.toHaveBeenCalled()
  })

  it('工作台清空再读回同一工作树只撤销确认，确实读不到仓库时才清除草稿', async () => {
    /** 工作台的后台同步在同一轮中先清空仓库，随后交付相同根目录的新对象。 */
    const { state, repository, updating, addRemote } = await reviewed()
    /** 根目录相同也必须撤回预览，保留正在编辑的输入。 */
    const before = repository.value!
    updating.value = true
    repository.value = null
    await nextTick()
    expect(state.opened.value).toBe(true)
    expect(state.preview.value).toBeNull()
    repository.value = { ...before }
    updating.value = false
    await state.confirm()
    expect(state.input.address).toBe(address)
    expect(addRemote).not.toHaveBeenCalled()
    repository.value = null
    await nextTick()
    expect(state.opened.value).toBe(false)
    expect(state.input.address).toBe('')
  })

  it.each(['项目', '工作树', '失去前台', '卸载'])('%s 变化清空本次输入，迟到的失败不回填错误或抢焦点', async change => {
    /** 预检还未完成时容器先离开原工作树。 */
    const { state, id, repository, active, restoreFocus, addRemote, scope } = workbench()
    /** 在原始弹窗销毁以后才返回诊断。 */
    const pending = delayed<AddRemotePreview>()
    vi.mocked(invoke).mockReturnValueOnce(pending.promise)
    state.open()
    state.input.address = address
    /** 不等待预检结束即切换状态。 */
    const old = state.inspect()
    if (change === '项目') id.value = '乙'
    else if (change === '工作树') repository.value!.root = 'D:/工作树乙'
    else if (change === '失去前台') active.value = false
    else scope.stop()
    pending.fail(address)
    await old
    expect(state.opened.value).toBe(false)
    expect(state.problem.value).toBe('')
    expect(state.input.address).toBe('')
    state.restoreFocus()
    await state.confirm()
    expect(restoreFocus).not.toHaveBeenCalled()
    expect(addRemote).not.toHaveBeenCalled()
  })
})

describe('写入互斥与失败恢复', () => {
  it('重复确认、关闭、返回和工作台读回均不能打断写入，失败后必须重新预检', async () => {
    /** 让写入跨越读回版本变化，再返回一条包含原地址的诊断。 */
    const { state, addRemote, updating, revision, repository } = await reviewed()
    /** 本次写入仍被工作台持有，弹窗必须保持开启。 */
    const pending = delayed<void>()
    addRemote.mockReturnValueOnce(pending.promise)
    /** 第一次确认同步置忙，第二次确认不应等到异步结果才被阻止。 */
    const writing = state.confirm()
    await state.confirm()
    updating.value = true
    revision.value++
    /** 后台读回会短暂置空仓库，不能提前解除正在写入的弹窗锁。 */
    const before = repository.value!
    repository.value = null
    await nextTick()
    state.close()
    state.back()
    expect(state.input.address).toBe('')
    expect(state.busy.value).toBe(true)
    expect(state.opened.value).toBe(true)
    repository.value = { ...before }
    updating.value = false
    pending.fail(new Error('配置被占用 ' + address))
    await writing
    expect(state.phase.value).toBe('edit')
    expect(state.problem.value).toMatch(/占用.*不会自动重试/)
    expect(state.problem.value).not.toContain('私有路径')
    expect(state.preview.value).toBeNull()
    await state.confirm()
    expect(addRemote).toHaveBeenCalledOnce()
    expect(invoke).toHaveBeenCalledOnce()
  })

  it('已经发出的写入由原工作台处理，迟到成功不会关闭新项目的弹窗', async () => {
    /** 同一控制器在原工作台响应到达之前已绑定到另一个项目。 */
    const { state, id, addRemote, restoreFocus } = await reviewed()
    /** 控制旧项目的写入回执时机。 */
    const pending = delayed<void>()
    addRemote.mockReturnValueOnce(pending.promise)
    /** 发出唯一一次显式确认。 */
    const old = state.confirm()
    id.value = '乙'
    state.open()
    state.input.address = 'D:/新项目样本'
    pending.finish()
    await old
    state.restoreFocus()
    expect(state.opened.value).toBe(true)
    expect(state.input.address).toBe('D:/新项目样本')
    expect(addRemote).toHaveBeenCalledOnce()
    expect(restoreFocus).not.toHaveBeenCalled()
  })
})
