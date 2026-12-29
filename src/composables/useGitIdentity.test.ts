import { beforeEach, describe, expect, it, vi } from 'vitest'
import { nextTick, ref } from 'vue'
import type { GitRepository } from '@/lib/git'
import { loadGitIdentity, type GitIdentity } from '@/lib/gitSetup'
import { identityFieldError, useGitIdentity } from './useGitIdentity'

/** 以受控的原生响应模拟仓库配置的版本变化，不接触本机 Git。 */
vi.mock('@/lib/gitSetup', () => ({ loadGitIdentity: vi.fn() }))

/** 姓名已继承全局配置，邮箱缺失。 */
const incomplete: GitIdentity = {
  root: '根', name: '林知', email: '', nameScope: 'global', emailScope: 'none', token: '旧配置', warning: null,
}
/** 一次成功保存后，两项来源均变成仓库自身。 */
const complete: GitIdentity = {
  ...incomplete, email: 'lin@example.invalid', nameScope: 'local', emailScope: 'local', token: '新配置',
}
/** 空仓已具备首次提交入口，无需先暂存才显示身份。 */
const unborn: GitRepository = { root: '根', branch: 'main', headState: 'unborn', changes: [], writeToken: '索引' }

/** 建立隔离的工作台状态，便于模拟切换标签、编辑期间重读和修正路径。 */
function mount(initial = unborn) {
  const project = ref({ id: '项目', path: '根/子目录' })
  const active = ref(true)
  const repository = ref<GitRepository | null>(initial)
  const revision = ref(0)
  const updating = ref(false)
  const saveIdentity = vi.fn().mockResolvedValue(complete)
  const view = useGitIdentity({ project: () => project.value, active: () => active.value, repository, updating, revision, saveIdentity })
  return { project, active, repository, revision, updating, saveIdentity, view }
}

describe('仓库身份编辑与首次提交提示', () => {
  beforeEach(() => { vi.resetAllMocks() })

  it('校验缺项与非法输入，允许中文姓名和本机域名', () => {
    expect(identityFieldError('', complete.email)).toContain('姓名')
    expect(identityFieldError('林<知>', complete.email)).toContain('姓名')
    expect(identityFieldError('林知', 'lin@\nwrong')).toContain('邮箱')
    expect(identityFieldError('林 知', 'lin+qa@localhost')).toBe('')
  })

  it('普通仓库无待提交内容不发查询，首次暂存后读取一次，继续暂存复用已有身份', async () => {
    vi.mocked(loadGitIdentity).mockResolvedValue(complete)
    const { view, repository, revision } = mount({ ...unborn, headState: 'branch' })
    expect(loadGitIdentity).not.toHaveBeenCalled()
    repository.value = { ...repository.value!, changes: [{ path: '说明', status: 'A', layer: 'staged', originalPath: null }] }
    await nextTick()
    await nextTick()
    expect(view.summary.value).toContain(complete.email)
    repository.value = { ...repository.value, writeToken: '变更索引' }
    await nextTick()
    expect(loadGitIdentity).toHaveBeenCalledTimes(1)
    revision.value++
    await nextTick()
    expect(loadGitIdentity).toHaveBeenCalledTimes(2)
  })

  it('空仓缺项可直接补齐，保存只沿用打开时看到的配置版本，连续确认只写一次', async () => {
    vi.mocked(loadGitIdentity).mockResolvedValue(incomplete)
    const { view, saveIdentity, revision } = mount()
    await nextTick()
    expect(view.missing.value).toBe(true)
    view.open()
    await nextTick()
    expect(view.name.value).toBe('林知')
    expect(view.canSave.value).toBe(false)
    view.email.value = complete.email
    revision.value++
    await nextTick()
    expect(loadGitIdentity).toHaveBeenCalledTimes(2)
    expect(view.canSave.value).toBe(true)
    await Promise.all([view.save(), view.save()])
    expect(saveIdentity).toHaveBeenCalledExactlyOnceWith('根', { expected: '旧配置', name: '林知', email: complete.email })
    expect(view.editing.value).toBe(false)
  })

  it('保存被拒后保留用户输入，手动重读才采用新配置，取消不写入', async () => {
    vi.mocked(loadGitIdentity).mockResolvedValue(incomplete)
    const { view, saveIdentity } = mount()
    view.open()
    await nextTick()
    view.name.value = '手动姓名'
    view.email.value = 'mail@example.invalid'
    saveIdentity.mockRejectedValueOnce('配置锁占用')
    await view.save()
    expect(view.editing.value).toBe(true)
    expect(view.error.value).toContain('配置锁占用')
    expect(view.name.value).toBe('手动姓名')
    expect(view.email.value).toBe('mail@example.invalid')
    vi.mocked(loadGitIdentity).mockResolvedValueOnce(complete)
    await view.read(true)
    expect(view.name.value).toBe(complete.name)
    expect(view.identity.value?.token).toBe('新配置')
    view.close()
    expect(view.editing.value).toBe(false)
    expect(saveIdentity).toHaveBeenCalledTimes(1)
  })

  it('更高范围覆盖时显示警告并保留表单，后台标签无法写入', async () => {
    vi.mocked(loadGitIdentity).mockResolvedValue(complete)
    const { view, active, saveIdentity } = mount()
    view.open()
    await nextTick()
    active.value = false
    await view.save()
    expect(saveIdentity).not.toHaveBeenCalled()
    active.value = true
    saveIdentity.mockResolvedValueOnce({ ...complete, warning: '工作树配置覆盖' })
    await view.save()
    expect(view.editing.value).toBe(true)
    expect(view.error.value).toBe('工作树配置覆盖')
    expect(view.canSave.value).toBe(false)
    await view.save()
    expect(saveIdentity).toHaveBeenCalledTimes(1)
  })

  it('路径修正后立即撤销旧编辑，迟到的查询不能泄漏另一仓库的身份', async () => {
    let release!: (value: GitIdentity) => void
    vi.mocked(loadGitIdentity).mockResolvedValueOnce(incomplete)
      .mockImplementationOnce(() => new Promise(resolve => { release = resolve }))
      .mockResolvedValueOnce({ ...complete, root: '新根', name: '新姓名' })
    const { view, project, repository } = mount()
    view.open()
    project.value.path = '新根'
    repository.value = { ...unborn, root: '新根' }
    await nextTick()
    release(complete)
    await nextTick()
    expect(view.identity.value?.name).toBe('新姓名')
    expect(view.name.value).toBe('')
    expect(view.editing.value).toBe(false)
  })

  it('读回时根目录不同则拒绝编辑，避免用另一仓库的令牌保存', async () => {
    vi.mocked(loadGitIdentity).mockResolvedValue({ ...complete, root: '错误工作树' })
    const { view } = mount()
    view.open()
    await nextTick()
    expect(view.error.value).toContain('工作树已变化')
    expect(view.canSave.value).toBe(false)
  })
})
