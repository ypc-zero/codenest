import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import type { ClonePreview, CloneResult } from '@/lib/gitClone'
import { previewData } from '@/lib/preview'
import { useGitClone } from './useGitClone'
import { cloneBlocked, data, importConfig, notice, pending, projectDraft, saveProjectField, scan } from './useWorkspace'

/** 仅模拟原生边界，预览、确认、取消、排队和快照应用均走真实实现。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: () => true, invoke: vi.fn() }))
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), save: vi.fn() }))

/** 故意使用与预检结果不同的父目录拼写和空名称，检测确认时的错误回填。 */
const input = { address: 'https://git.example.com/team/sample.git', parent: 'D:/代码/.', folder: '' }
/** 预览只给出脱敏主机和最终路径，令牌仅用于下一次确认。 */
const checked: ClonePreview = {
  endpoint: 'HTTPS · git.example.com', parent: 'D:\\代码', folder: 'sample', target: 'D:\\代码\\sample', token: '仅本次有效',
}

/** 可控的桌面回执，用于模拟排队、重复操作和迟到的异步响应。 */
function delayed<T>() {
  /** 用例显式结束本次操作，避免依赖实际定时或文件系统。 */
  let finish!: (value: T) => void
  /** 允许测试在任务运行时注入取消和超时等拒绝。 */
  let fail!: (reason: unknown) => void
  /** IPC 调用拿到的未完成结果。 */
  const promise = new Promise<T>((resolve, reject) => { finish = resolve; fail = reject })
  return { promise, finish, fail }
}

/** 以一次完整的成功预检进入确认页，仍然没有调用任何写入命令。 */
async function reviewed() {
  /** 本次用例独占的表单与控制器。 */
  const dialog = useGitClone()
  Object.assign(dialog.input, input)
  vi.mocked(invoke).mockResolvedValueOnce(checked)
  await dialog.inspect()
  expect(dialog.canConfirm.value).toBe(true)
  return dialog
}

/** 为本机清单准备一条可定位的新增记录，与现有示例文件夹区分。 */
function added() {
  /** 在独立的演示快照中保留原项目，模拟添加操作合并后的状态。 */
  const snapshot = previewData()
  /** 只从后端结果读取的标识，不能根据目录名或路径生成。 */
  const projectId = '克隆所得项目'
  snapshot.projects.push({ ...snapshot.projects[0], id: projectId, path: checked.target, name: checked.folder, manual: true })
  return { snapshot, projectId, created: true }
}

beforeEach(() => {
  vi.resetAllMocks()
  data.value = previewData()
  scan.value.running = false
  notice.value = null
})

afterEach(() => {
  expect(pending.value).toBe(0)
})

describe('克隆表单与本机检查', () => {
  it('空输入、含凭据的地址和多级目录可以原地修正，不把错误值发送给桌面端', async () => {
    /** 同一份表单需要连续恢复多种输入错误。 */
    const dialog = useGitClone()
    await dialog.inspect()
    expect(dialog.problem.value).toContain('仓库地址')
    dialog.input.address = input.address
    await dialog.inspect()
    expect(dialog.problem.value).toContain('父目录')
    dialog.input.parent = input.parent
    dialog.input.address = 'https://user:private@git.example.com/team/sample.git'
    await dialog.inspect()
    expect(dialog.problem.value).toContain('凭据')
    expect(dialog.problem.value).not.toContain('private')
    dialog.input.address = input.address
    for (const folder of ['..', 'a/b', 'a\\b']) {
      dialog.input.folder = folder
      await dialog.inspect()
      expect(dialog.problem.value).toContain('一级')
    }
    expect(invoke).not.toHaveBeenCalled()
    expect(dialog.input.parent).toBe(input.parent)
  })

  it('选择器取消或失败保留手填路径并隔离异常，选中后才更新父目录', async () => {
    /** 预填目录用于判断取消和异常是否错误地清除了原值。 */
    const dialog = useGitClone()
    dialog.input.parent = input.parent
    vi.mocked(open).mockResolvedValueOnce(null).mockRejectedValueOnce(new Error('选择器私密路径')).mockResolvedValueOnce('D:/新目录')
    await dialog.chooseParent()
    expect(dialog.input.parent).toBe(input.parent)
    await dialog.chooseParent()
    expect(dialog.problem.value).toContain('手动填写')
    expect(dialog.problem.value).not.toContain('私密路径')
    expect(notice.value).toBeNull()
    await dialog.chooseParent()
    expect(dialog.input.parent).toBe('D:/新目录')
    expect(dialog.problem.value).toBe('')
    expect(open).toHaveBeenCalledWith({ title: '选择克隆父目录', directory: true, multiple: false })
    expect(invoke).not.toHaveBeenCalled()
  })

  it('预检期间不能重复提交，关闭即清空输入，迟到的结果无法恢复确认状态', async () => {
    /** 可在预检返回前销毁的独立弹窗。 */
    const dialog = useGitClone()
    /** 由用例控制本机检查真正完成的时机。 */
    const response = delayed<ClonePreview>()
    vi.mocked(invoke).mockReturnValueOnce(response.promise)
    Object.assign(dialog.input, input)
    /** 首次预检尚未结束时模拟连续点击。 */
    const first = dialog.inspect()
    await dialog.inspect()
    await dialog.confirm()
    expect(dialog.close()).toBe(true)
    response.finish(checked)
    await first
    expect(dialog.input).toEqual({ address: '', parent: '', folder: '' })
    expect(dialog.preview.value).toBeNull()
    expect(dialog.phase.value).toBe('closed')
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_clone_preview', input)
  })

  it('预检异常不透出地址和密钥，返回修改后旧令牌失效，下一次预览沿用编辑值', async () => {
    /** 连续执行失败、成功、返回和重新预览，验证令牌逐次失效。 */
    const dialog = useGitClone()
    Object.assign(dialog.input, input)
    vi.mocked(invoke).mockRejectedValueOnce('目标已存在：D:/secret ' + input.address).mockResolvedValueOnce(checked)
    await dialog.inspect()
    expect(dialog.problem.value).toContain('已存在')
    expect(dialog.problem.value).not.toMatch(/secret|example/)
    expect(dialog.input).toEqual(input)
    await dialog.inspect()
    expect(dialog.problem.value).toBe('')
    dialog.back()
    dialog.input.folder = '另一个名称'
    await dialog.confirm()
    expect(dialog.preview.value).toBeNull()
    expect(invoke).toHaveBeenCalledTimes(2)
    vi.mocked(invoke).mockResolvedValueOnce({ ...checked, token: '' })
    await dialog.inspect()
    expect(invoke).toHaveBeenLastCalledWith('git_clone_preview', { ...input, folder: '另一个名称' })
    expect(dialog.canConfirm.value).toBe(false)
    expect(dialog.phase.value).toBe('edit')
  })
})

describe('克隆确认、并发与工作区快照', () => {
  it('确认使用预检时的原始输入和单次 UUID，双击、返回与关闭均不能打断写入', async () => {
    /** 已在确认页等待用户决定的弹窗。 */
    const dialog = await reviewed()
    /** 暂停原生传输以检查按钮重入与关闭限制。 */
    const transfer = delayed<CloneResult>()
    /** 由原生命令一并返回的新增记录。 */
    const addition = added()
    vi.mocked(invoke).mockReturnValueOnce(transfer.promise)
    // 即使界面外部意外改写了隐藏草稿，原生确认仍然只能收到预览的那份值。
    dialog.input.address = 'D:/其他仓库'
    /** 唯一允许调用原生克隆的确认操作。 */
    const writing = dialog.confirm()
    await dialog.confirm()
    dialog.back()
    expect(dialog.close()).toBe(false)
    expect(dialog.phase.value).toBe('running')
    expect(dialog.busy.value).toBe(true)
    expect(pending.value).toBe(1)
    expect(invoke).toHaveBeenLastCalledWith('git_clone_repository', {
      ...input, token: checked.token, operationId: expect.stringMatching(/^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/i),
    })
    transfer.finish({ target: checked.target, added: addition, warning: null })
    await writing
    await dialog.confirm()
    expect(dialog.phase.value).toBe('done')
    expect(dialog.result.value?.added?.projectId).toBe(addition.projectId)
    expect(dialog.input.address).toBe('')
    expect(data.value).toEqual(addition.snapshot)
    expect(invoke).toHaveBeenCalledTimes(2)
    expect(dialog.close()).toBe(true)
    expect(dialog.result.value).toBeNull()
  })

  it('先保存旧项目，再应用克隆快照，后续保存能使用刚新增的项目', async () => {
    /** 预览在排队前已完成，后续只有写入操作参与排序。 */
    const dialog = await reviewed()
    /** 未写回的行内保存，必须等到它完成才可启动克隆。 */
    const before = delayed<ReturnType<typeof previewData>>()
    /** 第一个项目改名后桌面端返回的快照。 */
    const first = previewData()
    first.projects[0].alias = '保存中的名称'
    /** 克隆后的快照应当同时包含前一笔更新。 */
    const addition = added()
    addition.snapshot.projects[0].alias = first.projects[0].alias
    /** 第三笔保存针对新增记录，能够验证实际应用快照的时序。 */
    const after = structuredClone(addition.snapshot)
    after.projects.at(-1)!.description = '新说明'
    vi.mocked(invoke).mockReturnValueOnce(before.promise)
      .mockResolvedValueOnce({ target: checked.target, added: addition, warning: null }).mockResolvedValueOnce(after)
    /** 分别记录三笔写入，不能依靠调用方逐笔等待来保证顺序。 */
    const saving = saveProjectField(first.projects[0].id, 'alias', first.projects[0].alias)
    /** 克隆命令与更新快照应占用同一队列位置。 */
    const writing = dialog.confirm()
    /** 当下尚不存在的项目必须等到前一笔快照应用后才允许编辑。 */
    const later = saveProjectField(addition.projectId, 'description', '新说明')
    /** 读取队尾应看到三笔写入的完整结果。 */
    const draft = projectDraft(addition.projectId)
    await Promise.resolve()
    expect(dialog.phase.value).toBe('waiting')
    expect(pending.value).toBe(3)
    expect(invoke).toHaveBeenCalledTimes(2)
    before.finish(first)
    await Promise.all([saving, writing, later])
    expect(await draft).toEqual(after.projects.at(-1))
    expect(data.value).toEqual(after)
    expect(vi.mocked(invoke).mock.calls.map(([command]) => command)).toEqual([
      'git_clone_preview', 'apply_action', 'git_clone_repository', 'apply_action',
    ])
  })

  it('等待工作区队列时取消，轮到该任务也不会启动克隆或取消其他任务', async () => {
    /** 从可确认的状态发起排队。 */
    const dialog = await reviewed()
    /** 临时占住队列的保存回执。 */
    const saving = delayed<ReturnType<typeof previewData>>()
    vi.mocked(invoke).mockReturnValueOnce(saving.promise)
    /** 正在保存的旧项目与本次克隆任务相互独立。 */
    const first = saveProjectField(data.value.projects[0].id, 'alias', '更新')
    /** 取消发生时该任务还没有原生操作标识。 */
    const writing = dialog.confirm()
    await dialog.cancel()
    expect(dialog.close()).toBe(false)
    saving.finish(previewData())
    await Promise.all([first, writing])
    expect(dialog.problem.value).toContain('取消')
    expect(dialog.input).toEqual(input)
    expect(vi.mocked(invoke).mock.calls.map(([command]) => command)).toEqual(['git_clone_preview', 'apply_action'])
  })

  it('扫描和配置导入期间禁止确认，任务排队后开始扫描也会在执行前重新检查', async () => {
    /** 先取得可用的令牌，再改变工作区状态。 */
    const dialog = await reviewed()
    scan.value.running = true
    expect(cloneBlocked.value).toContain('扫描')
    await dialog.confirm()
    scan.value.running = false
    /** 未完成的导入不能与克隆同时改写清单。 */
    const importing = delayed<ReturnType<typeof previewData>>()
    vi.mocked(invoke).mockReturnValueOnce(importing.promise)
    /** 执行真实工作区的配置导入入口。 */
    const applying = importConfig(previewData())
    expect(cloneBlocked.value).toContain('导入')
    await dialog.confirm()
    importing.finish(previewData())
    await applying
    expect(dialog.canConfirm.value).toBe(true)
    /** 在队列的微任务开始前模拟接收扫描事件。 */
    const writing = dialog.confirm()
    scan.value.running = true
    await writing
    expect(dialog.problem.value).toContain('扫描')
    expect(vi.mocked(invoke).mock.calls.map(([command]) => command)).toEqual(['git_clone_preview', 'import_config'])
  })

  it('落盘成功但入库失败仍停在完成页，保留真实路径且不重试或改写清单', async () => {
    /** 允许确认一次的克隆预览。 */
    const dialog = await reviewed()
    /** 入库失败后不能用空值覆盖现有快照。 */
    const previous = data.value
    /** 特意返回不同于预览的落盘路径，确保完成页采信最终结果。 */
    const completed = { target: 'D:\\代码\\实际目录', added: null, warning: '清单写入失败，请手动添加。' }
    vi.mocked(invoke).mockResolvedValueOnce(completed)
    await dialog.confirm()
    dialog.back()
    await dialog.inspect()
    await dialog.confirm()
    expect(dialog.result.value).toEqual(completed)
    expect(dialog.phase.value).toBe('done')
    expect(data.value).toBe(previous)
    expect(invoke).toHaveBeenCalledTimes(2)
  })
})

describe('克隆取消与失败恢复', () => {
  it('取消绕过清单队列且只绑定本次操作，已受理取消仍可能成功', async () => {
    /** 处于可确认状态的本机弹窗。 */
    const dialog = await reviewed()
    /** 等到取消回执先行返回，再模拟克隆成功。 */
    const transfer = delayed<CloneResult>()
    vi.mocked(invoke).mockReturnValueOnce(transfer.promise).mockResolvedValueOnce(true)
    /** 等待真实结果期间仍要保持工作区互斥。 */
    const writing = dialog.confirm()
    await Promise.resolve()
    /** 从实际发出的命令读取标识，取消不能重新生成 UUID。 */
    const operationId = (vi.mocked(invoke).mock.calls[1][1] as { operationId: string }).operationId
    await dialog.cancel()
    await dialog.cancel()
    expect(invoke).toHaveBeenLastCalledWith('git_cancel_clone', { operationId })
    expect(invoke).toHaveBeenCalledTimes(3)
    expect(dialog.cancellation.value).toContain('已申请')
    expect(dialog.close()).toBe(false)
    expect(dialog.busy.value).toBe(true)
    transfer.finish({ target: checked.target, added: added(), warning: null })
    await writing
    expect(dialog.phase.value).toBe('done')
    expect(dialog.cancellation.value).toBe('')
  })

  it.each([
    ['远端认证失败，请检查登录凭据或 SSH 密钥。', '认证失败'],
    ['无法连接远端，请检查网络、代理和证书设置。', '检查网络'],
    ['无法访问仓库或保存文件，请检查仓库地址和目录权限。', '访问权限'],
    ['克隆来源、目标目录、连接或换行设置已变化，请重新预览。', '已变化'],
    ['请先核对本机 Git 的 core.autocrlf 换行设置。', 'core.autocrlf'],
    ['请先核对本机 Git 的 core.eol 换行设置。', 'core.eol'],
    ['目标路径已经登记在工作台中，请选择其他文件夹或先核对原项目。', '项目清单'],
    ['Git 配置会重写这个仓库地址，请改用最终地址并重新预览。', '重写设置'],
  ])('区分桌面诊断 %s，并移除附带的外部信息', async (reason, message) => {
    /** 使用真实桌面诊断的前半段，确保宽泛的地址和凭据匹配不会掩盖故障类别。 */
    const dialog = await reviewed()
    vi.mocked(invoke).mockRejectedValueOnce(reason + ' private-detail')
    await dialog.confirm()
    expect(dialog.problem.value).toContain(message)
    expect(dialog.problem.value).not.toContain('private-detail')
  })

  it.each(['克隆超时', '克隆已取消', '认证失败', '未知异常'])('%s 时清除令牌、保留草稿，不泄露原始异常或自动重试', async reason => {
    /** 每种异常独立消费一次确认。 */
    const dialog = await reviewed()
    /** 失败未返回快照，原清单应保持原引用。 */
    const previous = data.value
    vi.mocked(invoke).mockRejectedValueOnce(new Error(reason + ' D:/secret ' + input.address))
    await dialog.confirm()
    await dialog.confirm()
    expect(dialog.problem.value).toContain(reason === '未知异常' ? '未完成' : reason.replace('克隆', ''))
    expect(dialog.problem.value).not.toMatch(/secret|example|Error/)
    expect(dialog.input).toEqual(input)
    expect(dialog.preview.value).toBeNull()
    expect(dialog.phase.value).toBe('edit')
    expect(data.value).toBe(previous)
    expect(notice.value).toBeNull()
    expect(invoke).toHaveBeenCalledTimes(2)
    // 失败不会让工作区队列停在拒绝状态。
    expect(await projectDraft(previous.projects[0].id)).toEqual(previous.projects[0])
  })

  it('迟到的取消响应不能覆盖下一次显式预览与确认，新的任务使用新标识', async () => {
    /** 在同一个弹窗内完成两次显式预览。 */
    const dialog = await reviewed()
    /** 首次克隆将被取消。 */
    const first = delayed<CloneResult>()
    /** 取消申请比首次克隆更晚收到回执。 */
    const cancellation = delayed<boolean>()
    /** 第二次克隆独立等待完成，不应受到旧任务影响。 */
    const second = delayed<CloneResult>()
    vi.mocked(invoke).mockReturnValueOnce(first.promise).mockReturnValueOnce(cancellation.promise)
      .mockResolvedValueOnce({ ...checked, token: '新令牌' }).mockReturnValueOnce(second.promise)
    /** 在第一笔命令真正启动后发出取消。 */
    const writing = dialog.confirm()
    await Promise.resolve()
    /** 将此取消申请保留到下一笔操作开始。 */
    const stopping = dialog.cancel()
    first.fail('克隆已取消')
    await writing
    await dialog.inspect()
    /** 第二次显式确认应当得到新的标识。 */
    const next = dialog.confirm()
    await Promise.resolve()
    cancellation.fail('原始异常')
    await stopping
    expect(dialog.cancellation.value).toBe('')
    expect(dialog.phase.value).toBe('running')
    /** 提取两次克隆请求，对比令牌和任务标识。 */
    const requests = vi.mocked(invoke).mock.calls.filter(([command]) => command === 'git_clone_repository')
      .map(([, fields]) => fields as { operationId: string; token: string })
    expect(requests[0].operationId).not.toBe(requests[1].operationId)
    expect(requests[1].token).toBe('新令牌')
    second.finish({ target: checked.target, added: added(), warning: null })
    await next
  })
})
