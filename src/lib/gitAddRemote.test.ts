import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import {
  addGitRemote, addRemoteProblem, previewGitAddRemote, previewGitEditRemote, remoteNameProblem,
  type AddRemotePreview, type AddRemoteRequest, type EditRemotePreview,
} from './gitAddRemote'

/** 仅替换原生桥接，所有地址使用保留域名或虚构目录，不调用本机 Git 和真实仓库。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 原始请求特意包含非默认端口和转义路径，用以核对传参没有经过 URL 重写。 */
const request: AddRemoteRequest = {
  expected: '工作树版本', remote: '备份_2.a-b', address: 'https://Git.example.invalid:8443/team/%E7%94%B2.git', token: '单次确认',
}
/** 模拟本机预检对外只披露协议和主机端口，获取规则必须逐字对应待添加名称。 */
const checked: AddRemotePreview = {
  root: 'D:/示例项目', remote: request.remote, endpoint: 'HTTPS · git.example.invalid:8443',
  fetchSpec: '+refs/heads/*:refs/remotes/备份_2.a-b/*', token: request.token,
}
/** 编辑预检只增加旧目标的脱敏摘要，不需要原始地址或获取规则。 */
const edited: EditRemotePreview = {
  root: checked.root, remote: checked.remote, previousEndpoint: 'SSH · old.invalid:2222', endpoint: checked.endpoint, token: checked.token,
}

beforeEach(() => {
  vi.resetAllMocks()
  vi.mocked(isTauri).mockReturnValue(true)
})

afterEach(() => {
  vi.unstubAllGlobals()
  vi.resetModules()
})

describe('添加远端的原生命令边界', () => {
  it('使用原生允许的中英文名称范围、UTF-8 长度和 Windows 设备名规则', () => {
    for (const name of ['_备份.1-new', '中文'.repeat(42) + '甲', '双端.确定-2', 'backup', 'COM10']) {
      expect(remoteNameProblem(name, [])).toBe('')
    }
    for (const name of ['_', '_-_', 'Head', 'MERGE_HEAD', 'refs', 'Tags', 'COM0.x', 'nul', 'lpt5.a', 'GlPaT-sample',
      'ghp_example', '甲'.repeat(86), 'a'.repeat(256), '𠀁', 'default', 'x.LOCK']) {
      expect(remoteNameProblem(name, [])).not.toBe('')
    }
  })

  it('预览和确认分别投影必要字段，不允许调用者改写项目、配置范围或追加联网操作', async () => {
    /** 额外字段模拟未受类型约束的调用方，均不应出现在 IPC 载荷中。 */
    const extra = { ...request, projectId: '乙', fetchSpec: '+refs/*:refs/*', push: true, upstream: 'main' }
    vi.mocked(invoke).mockResolvedValueOnce({ ...checked, address: request.address }).mockResolvedValueOnce(null)
    expect(await previewGitAddRemote('甲', extra)).toEqual(checked)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_add_remote_preview', {
      projectId: '甲', expected: request.expected, remote: request.remote, address: request.address,
    })
    expect(await addGitRemote('甲', extra)).toBeNull()
    expect(invoke).toHaveBeenCalledTimes(2)
    expect(invoke).toHaveBeenLastCalledWith('git_add_remote', { projectId: '甲', ...request })
  })

  it.each([
    ['http://example.invalid/repo', 'HTTP · example.invalid'],
    ['ssh://git@[2001:db8::1]:2222/team/repo.git', 'SSH · [2001:db8::1]:2222'],
    ['git@company_git:team/repo.git', 'SSH · company_git'],
    ['git@internal.invalid:/srv/team.git', 'SSH · internal.invalid'],
    ['dev.user@company_git:/srv/工作台.git', 'SSH · company_git'],
    ['https://Example.invalid:443/owner/repo', 'HTTPS · example.invalid'],
    ['D:\\离线 样例\\仓库.git', '文件仓库（路径已隐藏）'],
    ['/tmp/隔离样例.git', '本机文件协议'],
  ])('保留 %s 的原始拼写，只返回已脱敏的目标', async (address, endpoint) => {
    vi.mocked(invoke).mockResolvedValueOnce({ ...checked, endpoint })
    expect((await previewGitAddRemote('甲', { ...request, address })).endpoint).toBe(endpoint)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_add_remote_preview', {
      projectId: '甲', remote: request.remote, expected: request.expected, address,
    })
  })

  it('不接受空令牌、错误远端、非标准获取范围或夹带账号和路径的预览', async () => {
    for (const change of [
      { root: ' ' }, { remote: '其他' }, { token: ' ' }, { endpoint: request.address },
      { endpoint: 'HTTPS · git.example.invalid:8443/team/private.git' }, { endpoint: 'HTTPS · user@git.example.invalid' },
      { endpoint: 'HTTPS · other.invalid' }, { endpoint: 'SSH · git.example.invalid:8443' },
      { fetchSpec: '+refs/heads/*:refs/remotes/其他/*' }, { fetchSpec: checked.fetchSpec + '\n+refs/*:refs/*' },
    ]) {
      vi.mocked(invoke).mockResolvedValueOnce({ ...checked, ...change })
      await expect(previewGitAddRemote('甲', request)).rejects.toThrow('重新预览')
    }
    expect(vi.mocked(invoke).mock.calls.every(([command]) => command === 'git_add_remote_preview')).toBe(true)
  })

  it('缺失确认信息、凭据、查询参数、控制字符和不支持的协议都不能绕过界面直接交给桌面端', async () => {
    for (const address of [
      'https://user@example.invalid/a', 'http://user:pass@example.invalid/a', 'ssh://git:pass@example.invalid/a',
      'ssh://@example.invalid/a', 'ssh://login@other@example.invalid/a', 'D:/隔离样例?token=sample',
      'ssh://git%3Apass@example.invalid/a', 'ssh://ghp_sample@example.invalid/a', 'https://example.invalid/a?x=1',
      'git@example.invalid:team/a#tag', 'https://example.invalid/a%3Fquery', 'git://example.invalid/a',
      'dev.user@company_git:-option', 'dev:pass@company_git:path', '-user@company_git:path',
      'user@company_git:team%2Fprivate', 'user@company_git:team:private', 'user@company_git://private',
      'https://example.invalid/a\n', ' https://example.invalid/a', 'https://example.invalid/\u202eabc',
      'file:///D:/samples', 'D:相对目录', './folder', '\\\\server\\share', '//server/share', '',
    ]) {
      await expect(previewGitAddRemote('甲', { ...request, address })).rejects.toThrow()
      await expect(addGitRemote('甲', { ...request, address })).rejects.toThrow()
    }
    for (const missing of [{ expected: '' }, { token: ' ' }, { remote: '' }, { remote: 'a/b' }]) {
      await expect(addGitRemote('甲', { ...request, ...missing })).rejects.toThrow()
    }
    await expect(addGitRemote('', request)).rejects.toThrow()
    expect(invoke).not.toHaveBeenCalled()
  })

  it('工作台只能拿到安全提示，写入拒绝不透传原始诊断、不自动重试', async () => {
    /** 桌面端可能同时返回警告、锁冲突和不可识别的异常，均不得泄露原始地址或令牌。 */
    const diagnostic = request.address + ' ' + request.token
    /** 只有明确的写后警告可以原样显示，即使泄露文本未被通用格式规则识别也不能透出。 */
    const warning = '远端配置已写入，但无法确认实际生效结果，请刷新并核对配置，勿重复添加。'
    vi.mocked(invoke).mockResolvedValueOnce(warning).mockResolvedValueOnce(diagnostic).mockResolvedValueOnce('内部私密项目名')
      .mockRejectedValueOnce('配置被占用 ' + diagnostic).mockRejectedValueOnce(new Error(diagnostic))
    expect(await addGitRemote('甲', request)).toBe(warning)
    expect(await addGitRemote('甲', request)).not.toMatch(/example|单次确认/)
    expect(await addGitRemote('甲', request)).toBe('请刷新「远端与上游」核对添加结果，避免重复添加。')
    await expect(addGitRemote('甲', request)).rejects.toThrow(/^配置正在被占用，请等待其他 Git 操作结束后重新检查。$/)
    await expect(addGitRemote('甲', request)).rejects.toThrow(/^无法确认远端配置，请刷新「远端与上游」并核对仓库配置。$/)
    expect(invoke).toHaveBeenCalledTimes(5)
  })

  it('预检和工作台重复归类后仍保留正确的操作建议，不把本机目录要求误判成远端重名', () => {
    /** 输入使用原有 Git 命令的诊断措辞，每种情况都附带一段不得回显的虚构路径。 */
    const cases = [
      ['请选择已存在、可访问的本机仓库目录', '绝对目录'], ['名称对应的引用范围重叠', '跟踪引用'],
      ['远端名称已被占用', '新名称'], ['远端名称无效', '符合规则'], ['配置锁冲突', '等待其他 Git 操作'],
      ['工作树状态已变化', '重新预览'], ['配置只读', '读写权限'], ['地址包含凭据', '访问令牌'],
      ['Git 地址被重写', '重写'], ['无法识别地址协议', '协议和主机'],
      ['请选择其他本机仓库的工作树根目录或裸仓库绝对目录，不能指向当前仓库。', '不能指向当前仓库'],
      ['请检查 HTTP、HTTPS 或 SSH 仓库地址，移除凭据、查询和片段。', '协议和主机'],
    ]
    for (const [reason, guidance] of cases) {
      /** 异常先通过 IPC，再经工作台转为 Error 交给弹窗，不能在第二次匹配时改变类别。 */
      const message = addRemoteProblem(reason + ' ' + request.address)
      expect(message).toContain(guidance)
      expect(message).not.toContain('example.invalid')
      expect(addRemoteProblem(new Error(message))).toBe(message)
    }
  })
})

describe('修改远端地址的原生命令边界', () => {
  it('预检和保存均只投影允许字段，编辑标记只供选择命令，原地址不进入结果', async () => {
    /** 多余字段模拟不可直接信任的调用方和响应。 */
    const extra = { ...request, edit: true, previousAddress: 'ssh://old.invalid/private', push: true, fetchSpec: checked.fetchSpec }
    vi.mocked(invoke).mockResolvedValueOnce({ ...extra, ...edited }).mockResolvedValueOnce(null)
    expect(await previewGitEditRemote('甲', extra)).toEqual(edited)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_preview_edit_remote', {
      projectId: '甲', expected: request.expected, remote: request.remote, address: request.address,
    })
    expect(await addGitRemote('甲', extra)).toBeNull()
    expect(invoke).toHaveBeenCalledTimes(2)
    expect(invoke).toHaveBeenLastCalledWith('git_edit_remote', { projectId: '甲', ...request })
  })

  it('拒绝夹带路径或凭据的旧摘要、与输入不符的新摘要和无效预检身份', async () => {
    for (const previousEndpoint of [undefined, '', request.address, 'HTTPS · user@old.invalid', 'SSH · old.invalid/private',
      'HTTPS · ghp_sample.invalid', '文件仓库（D:/private）', 'HTTPS · old.invalid\n诊断']) {
      vi.mocked(invoke).mockResolvedValueOnce({ ...edited, previousEndpoint })
      await expect(previewGitEditRemote('甲', request)).rejects.toThrow('重新预览')
    }
    for (const change of [{ endpoint: '文件仓库（路径已隐藏）' }, { endpoint: 'HTTPS · other.invalid:8443' },
      { endpoint: request.address }, { token: ' ' }, { remote: '其他' }, { root: '' }]) {
      vi.mocked(invoke).mockResolvedValueOnce({ ...edited, ...change })
      await expect(previewGitEditRemote('甲', request)).rejects.toThrow('重新预览')
    }
    expect(vi.mocked(invoke).mock.calls.every(([command]) => command === 'git_preview_edit_remote')).toBe(true)
  })

  it('支持已隐藏路径的本机仓库，两个摘要相同也应由原生端核对完整地址', async () => {
    /** 替换本机仓库路径时两个摘要均为固定说明，不凭摘要判定相同地址。 */
    const endpoint = '文件仓库（路径已隐藏）'
    const view = { ...edited, previousEndpoint: endpoint, endpoint }
    vi.mocked(invoke).mockResolvedValueOnce(view)
    expect(await previewGitEditRemote('甲', { ...request, address: 'D:/新仓库' })).toEqual(view)
  })

  it('拦截敏感输入、空令牌及错误的编辑标志，不尝试改走新增', async () => {
    /** 编辑同样禁止向桌面端发送明显夹带账号或查询参数的地址。 */
    const unsafe = { ...request, edit: true, address: 'https://user:pass@example.invalid/private' }
    await expect(previewGitEditRemote('甲', unsafe)).rejects.toThrow('请移除')
    await expect(addGitRemote('甲', unsafe)).rejects.toThrow('请移除')
    await expect(addGitRemote('甲', { ...request, edit: true, token: '' })).rejects.toThrow('重新预览')
    await expect(addGitRemote('甲', { ...request, edit: 'true' as unknown as boolean })).rejects.toThrow('重新预览')
    expect(invoke).not.toHaveBeenCalled()
  })

  it('预检拒绝、写入失败和写后警告仅提供固定建议，不泄露地址或令牌，不自动重试', async () => {
    /** 模拟复杂远端、令牌过期以及写后无法确认的结果。 */
    const diagnostic = request.address + ' ' + request.token
    vi.mocked(invoke).mockRejectedValueOnce('配置含 pushurl ' + diagnostic)
      .mockRejectedValueOnce('预检令牌已过期 ' + diagnostic).mockResolvedValueOnce(diagnostic)
    await expect(previewGitEditRemote('甲', request)).rejects.toThrow(/^仅支持单一地址的普通远端.*规则。$/)
    await expect(addGitRemote('甲', { ...request, edit: true })).rejects.toThrow(/^工作树或远端配置已变化，请刷新后重新预览。$/)
    expect(await addGitRemote('甲', { ...request, edit: true })).toBe('请刷新「远端与上游」核对地址修改结果，避免重复保存。')
    expect(invoke).toHaveBeenCalledTimes(3)
  })

  it('编辑名称固定时，同名和引用冲突不能提示用户在只读表单中更名', () => {
    for (const reason of ['同名冲突', '引用冲突', '相同名称的远端', '远端名称已存在']) {
      /** 原生桥接和弹窗可能先后归类，同一错误应始终提示核对配置，不展示诊断原文。 */
      const guidance = addRemoteProblem(reason + ' ' + request.address, true)
      expect(guidance).toMatch(/重新预览|普通远端/)
      expect(guidance).not.toMatch(/名称|无需修改|example.invalid/)
      expect(addRemoteProblem(new Error(guidance), true)).toBe(guidance)
    }
    expect(addRemoteProblem('新旧地址相同', true)).toContain('无需修改')
  })
})

describe('普通浏览器与固定演示隔离', () => {
  it('普通浏览器和误带演示参数的桌面窗口都不能执行原生预检或写入', async () => {
    vi.mocked(isTauri).mockReturnValue(false)
    await expect(previewGitAddRemote('甲', request)).rejects.toThrow('桌面')
    await expect(addGitRemote('甲', request)).rejects.toThrow('桌面')
    await expect(previewGitEditRemote('甲', request)).rejects.toThrow('桌面')
    await expect(addGitRemote('甲', { ...request, edit: true })).rejects.toThrow('桌面')
    vi.mocked(isTauri).mockReturnValue(true)
    vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=empty' } })
    await expect(previewGitAddRemote('甲', request)).rejects.toThrow('桌面')
    await expect(addGitRemote('甲', request)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })

  it.each(['noRemote', 'empty', 'detached', 'normal'])('开发演示 %s 仅返回固定样例，拒绝伪造的有效令牌', async setup => {
    vi.mocked(isTauri).mockReturnValue(false)
    vi.stubGlobal('window', { location: { search: '?previewGit=1&setup=' + setup + '&address=private' } })
    vi.resetModules()
    /** 重新加载模块以复现当前浏览器首次进入指定演示网址的行为。 */
    const api = await import('./gitAddRemote')
    /** 只有「无远端」这一固定场景可展示 origin，其余场景都有既有 origin。 */
    const remote = setup === 'noRemote' ? 'origin' : 'mirror'
    expect(await api.previewGitAddRemote('甲', request)).toEqual({
      root: '演示工作树', remote, endpoint: 'HTTPS · git.example.com', fetchSpec: '+refs/heads/*:refs/remotes/' + remote + '/*', token: '',
    })
    await expect(api.addGitRemote('甲', request)).rejects.toThrow('桌面')
    await expect(api.previewGitEditRemote('甲', request)).rejects.toThrow('重新预览')
    if (setup !== 'noRemote') {
      expect(await api.previewGitEditRemote('甲', { ...request, remote: 'backup' })).toEqual({
        root: '演示工作树', remote: 'backup', previousEndpoint: 'SSH · backup.example', endpoint: 'HTTPS · git.example.com', token: '',
      })
    }
    await expect(api.addGitRemote('甲', { ...request, edit: true })).rejects.toThrow('桌面')
    vi.mocked(isTauri).mockReturnValue(true)
    await expect(api.addGitRemote('甲', request)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })
})
