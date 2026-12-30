import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import type { ConflictRequest, ConflictReview } from './gitConflictWrite'

/** 只核对命令和字段，不打开仓库或备份。 */
vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn(), isTauri: vi.fn() }))

/** 真实桌面、普通浏览器与显式演示分别初始化，避免模块缓存掩盖环境判断。 */
async function environment(desktop: boolean, search = '') {
  vi.stubGlobal('window', { location: { search } })
  vi.mocked(isTauri).mockReturnValue(desktop)
  vi.resetModules()
  return import('./gitConflictWrite')
}

/** 写回覆盖全部合法选项，仓库和正文快照令牌刻意不同。 */
const request: ConflictRequest = {
  path: '文档/甲 乙.txt', expected: '列表', draftToken: '原文', choices: ['first', 'second', 'both', 'reverse', 'base'],
}
/** 待确认的工作树、备份和差异只用于界面显示。 */
const response: ConflictReview = {
  root: '工作树', path: request.path, backup: '管理目录/原件', ticket: '票据', restore: false,
  beforeSize: 24, afterSize: 0, diff: { kind: 'patch', content: '-原件' },
}

describe('单文件冲突写回边界', () => {
  beforeEach(() => vi.resetAllMocks())
  afterEach(() => { vi.unstubAllGlobals(); vi.resetModules() })

  it.each([false, true])('只发送指定字段，确认时另附票据，还原 %s', async restore => {
    /** 额外混入正文及备份字段，确认两条命令都主动过滤。 */
    const api = await environment(true)
    /** 还原仅使用列表版本和路径。 */
    const expected: ConflictRequest = restore ? { ...request, draftToken: null, choices: [] } : request
    /** 模拟带额外属性的界面对象。 */
    const input = { ...expected, backup: response.backup, content: '不应发送' }
    vi.mocked(invoke).mockResolvedValueOnce({ ...response, restore })
    await api.reviewGitConflict('甲', input, response.root)
    expect(invoke).toHaveBeenCalledExactlyOnceWith('git_conflict_review', { projectId: '甲', request: expected })
    await api.applyGitConflict('甲', input, response.ticket)
    expect(invoke).toHaveBeenLastCalledWith('git_conflict_apply', { projectId: '甲', request: expected, ticket: response.ticket })
  })

  it.each(['', '?previewGit=1&setup=conflict'])('浏览器 %s 拒绝核对与确认', async search => {
    /** 即使传入非空令牌也不能访问桌面命令。 */
    const api = await environment(false, search)
    await expect(api.reviewGitConflict('甲', request, response.root)).rejects.toThrow('桌面')
    await expect(api.applyGitConflict('甲', request, response.ticket)).rejects.toThrow('桌面')
    expect(invoke).not.toHaveBeenCalled()
  })

  it('不完整令牌或方向与选择不一致时不调用 IPC', async () => {
    /** 写回和还原不得互相降级。 */
    const api = await environment(true)
    for (const input of [{ expected: '' }, { draftToken: null }, { draftToken: '' }, { choices: [] }]) {
      await expect(api.reviewGitConflict('甲', { ...request, ...input }, response.root)).rejects.toThrow('刷新')
    }
    await expect(api.applyGitConflict('甲', request, ' ')).rejects.toThrow('票据')
    expect(invoke).not.toHaveBeenCalled()
  })

  it.each([{ root: '乙' }, { path: '乙' }, { restore: true }, { ticket: '' }, { backup: '' },
    { diff: { kind: 'large', content: '过大' } }, { diff: { kind: 'patch', content: '' } },
  ])('拒绝无法核实或无法显示的差异 %j', async change => {
    /** 无法展示真实差异时不给出确认机会。 */
    const api = await environment(true)
    vi.mocked(invoke).mockResolvedValueOnce({ ...response, ...change })
    await expect(api.reviewGitConflict('甲', request, response.root)).rejects.toThrow('核实')
    expect(invoke).toHaveBeenCalledOnce()
  })
})
