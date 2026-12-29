import { afterEach, describe, expect, it, vi } from 'vitest'
import { invoke, isTauri } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'
import { useGitClone } from '@/composables/useGitClone'
import { data } from '@/composables/useWorkspace'
import { cancelGitClone, cloneExample, cloneGitRepository, previewGitClone } from './gitClone'

/** 默认以普通浏览器启动应用，只在验证命令参数时显式启用桌面边界。 */
vi.mock('@tauri-apps/api/core', () => ({ isTauri: vi.fn(() => false), invoke: vi.fn() }))
vi.mock('@tauri-apps/plugin-dialog', () => ({ open: vi.fn(), save: vi.fn() }))

/** 模拟固定输入，保留空文件夹名和路径原貌，避免客户端擅自推断或规范化。 */
const request = { address: 'git@git.example.com:team/repo.git', parent: 'D:/工作区/.', folder: '' }

afterEach(() => {
  vi.unstubAllGlobals()
  vi.resetAllMocks()
})

describe('克隆 IPC 边界', () => {
  it('只发送约定字段，预览不携带令牌，确认不携带推断目标，取消只发任务标识', async () => {
    vi.mocked(isTauri).mockReturnValue(true)
    /** 特意混入界面字段，防止把整个响应或项目标识透传给原生端。 */
    const extra = { ...request, token: '本次检查', operationId: crypto.randomUUID(), projectId: '已有项目', target: '错误目标' }
    await previewGitClone(extra)
    await cloneGitRepository(extra)
    await cancelGitClone(extra.operationId)
    expect(vi.mocked(invoke).mock.calls).toEqual([
      ['git_clone_preview', request],
      ['git_clone_repository', { ...request, token: extra.token, operationId: extra.operationId }],
      ['git_cancel_clone', { operationId: extra.operationId }],
    ])
  })

  it('确认令牌或任务标识缺失时拒绝桌面写入', async () => {
    vi.mocked(isTauri).mockReturnValue(true)
    await expect(cloneGitRepository({ ...request, token: '', operationId: crypto.randomUUID() })).rejects.toThrow('预览')
    await expect(cloneGitRepository({ ...request, token: '有效', operationId: '' })).rejects.toThrow('预览')
    await expect(cancelGitClone('')).rejects.toThrow('标识')
    expect(invoke).not.toHaveBeenCalled()
  })

  it.each(['', '?previewGit=1'])('浏览器 %s 只展示固定示例，禁止选择目录、真实克隆、取消和保存', async search => {
    vi.stubGlobal('window', { location: { search } })
    /** 无论调用方输入什么，都不得将地址送到外部或持久化。 */
    const write = vi.fn()
    vi.stubGlobal('localStorage', { setItem: write })
    vi.stubGlobal('fetch', vi.fn())
    /** 使用真实状态控制器，验证绕过按钮的调用也无法触达桌面端。 */
    const dialog = useGitClone()
    expect(dialog.input).toEqual(cloneExample)
    await dialog.chooseParent()
    await dialog.inspect()
    expect(dialog.phase.value).toBe('review')
    expect(dialog.preview.value).toEqual(await previewGitClone(request))
    expect(dialog.preview.value?.token).toBe('')
    expect(dialog.canConfirm.value).toBe(false)
    await dialog.confirm()
    await dialog.cancel()
    await expect(cloneGitRepository({ ...request, token: '伪造', operationId: crypto.randomUUID() })).rejects.toThrow('桌面')
    await expect(cancelGitClone('任务')).rejects.toThrow('桌面')
    expect(open).not.toHaveBeenCalled()
    expect(invoke).not.toHaveBeenCalled()
    expect(fetch).not.toHaveBeenCalled()
    expect(write).not.toHaveBeenCalled()
    expect(data.value.projects).toHaveLength(0)
  })
})
