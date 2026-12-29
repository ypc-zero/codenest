import { computed, ref, watch, type Ref } from 'vue'
import { loadGitIdentity, type GitIdentity, type GitPerson, type IdentityRequest, type IdentityScope } from '@/lib/gitSetup'
import { previewGit, type GitRepository } from '@/lib/git'

/** 工作台提供项目、可见性和受保护的保存入口，配置表单不直接调用写命令。 */
interface IdentityContext {
  /** 标签绑定的项目及其当前路径。 */ project: () => { id: string; path: string }
  /** 失去前台时禁止新写入。 */ active: () => boolean
  /** 只接受这个工作树的配置读回。 */ repository: Readonly<Ref<GitRepository | null>>
  /** 切换分支或读回期间暂停配置变更。 */ updating: Readonly<Ref<boolean>>
  /** 窗口重新激活或工作树写入后可能有新的配置。 */ revision: Readonly<Ref<number>>
  /** 交给工作台统一互斥，失败时由表单保留输入。 */ saveIdentity: (root: string, request: IdentityRequest) => Promise<GitIdentity>
}

/** Git --show-scope 返回值对应的中文来源。 */
export const identityScopes: Record<IdentityScope, string> = {
  local: '仓库', global: '全局', system: '系统', worktree: '工作树', command: '命令行', none: '未设置',
}

/** 姓名与邮箱分别检查，保留用户原文供修正。更具体的配置限制由桌面端再次确认。 */
export function identityFieldError(name: string, email: string) {
  if (!name.trim()) return '请填写提交姓名。'
  if (name !== name.trim() || /[<>\x00-\x1f\x7f]/.test(name)) return '姓名不能有首尾空白、尖括号或控制字符。'
  if (!email.trim()) return '请填写提交邮箱。'
  if (!/^[^@\s<>\x00-\x1f\x7f]+@[^@\s<>\x00-\x1f\x7f]+$/.test(email)) return '请检查邮箱，示例为 name@example.com。'
  return ''
}

/** 身份读取与仓库状态分开计数。用户编辑期间保留打开时的令牌，避免焦点切换静默覆盖配置。 */
export function useGitIdentity(ctx: IdentityContext) {
  /** 最后一次成功读取的配置。 */ const identity = ref<GitIdentity | null>(null)
  /** 正在进行的读取，不会阻止选择文件。 */ const loading = ref(false)
  /** 保存完成前不能再次写入或关闭表单。 */ const saving = ref(false)
  /** 读取及保存失败时展示原始诊断。 */ const error = ref('')
  /** 表单可见时冻结原始配置，只有用户手动重读才会替换。 */ const editing = ref(false)
  /** 独立的身份草稿不复用提交消息。 */ const name = ref('')
  /** 用户输入的邮箱，不自动复制到其他工作树。 */ const email = ref('')
  /** 请求代号同时用于使迟到的保存和加载结果失效。 */
  let serial = 0
  /** 只有已应用的配置才能复用，同版本在途请求可共享但不能冒充成功结果。 */
  let checked = ''
  /** 当前查询对应的工作树、分支和刷新版本。 */
  let reading = ''
  /** 表单首次读取也可能与工作树变更交错，不能依赖尚未返回的身份判断归属。 */
  let editingRoot = ''
  /** 由项目身份和路径共同隔离，修正路径也要撤销旧表单。 */
  const projectKey = computed(() => JSON.stringify([ctx.project().id, ctx.project().path]))
  /** 空仓和待提交时主动展示身份，其他情况按顶栏入口查询。 */
  const needed = computed(() => ctx.repository.value?.headState === 'unborn'
    || !!ctx.repository.value?.changes.some(change => change.layer === 'staged'))
  /** Git 允许将作者和提交者分开配置，缺失任一角色的有效字段都要先引导核对。 */
  const missing = computed(() => {
    const item = identity.value
    return !!item && [item.author ?? item, item.committer ?? item].some(role => !role.name.trim() || !role.email.trim())
  })
  /** 将角色名称和邮箱拼成一行，长内容由按钮的完整提示补充。 */
  function describe(item: GitPerson) {
    return [item.name || '未设置姓名', item.email || '未设置邮箱'].join(' · ')
  }
  /** 摘要按钮保留完整姓名、邮箱和来源作为提示，避免窄窗口截断关键信息。 */
  const summary = computed(() => {
    const item = identity.value
    if (loading.value) return '正在读取提交身份…'
    if (error.value) return '重新核对提交身份'
    if (!item) return '设置提交身份'
    if (item.author || item.committer) return '作者 ' + describe(item.author ?? item) + '，提交者 ' + describe(item.committer ?? item)
    return missing.value ? '设置提交身份' : describe(item)
  })
  const invalid = computed(() => identityFieldError(name.value, email.value))
  const canSave = computed(() => editing.value && ctx.active() && !ctx.updating.value && !saving.value && !loading.value
    && !previewGit && !!identity.value?.token && !identity.value.warning
    && identity.value.root === ctx.repository.value?.root && !invalid.value)

  /** 在更换项目或离开时撤销查询，避免旧配置露出到下一仓库。 */
  function reset() {
    ++serial
    checked = reading = editingRoot = ''
    identity.value = null
    error.value = ''
    loading.value = saving.value = editing.value = false
    name.value = email.value = ''
  }

  /** 仅为当前真实工作树读取配置，身份请求慢于切仓时丢弃结果。 */
  async function read(fill: boolean) {
    const repo = ctx.repository.value
    if (!repo || !ctx.active() || saving.value || ctx.updating.value) return
    const { root } = repo
    const key = JSON.stringify([root, repo.branch, ctx.revision.value])
    reading = key
    const request = ++serial
    loading.value = true
    error.value = ''
    try {
      const result = await loadGitIdentity(ctx.project().id)
      if (request !== serial) return
      if (ctx.repository.value?.root !== root || ctx.repository.value.branch !== repo.branch) {
        // 外部切换分支后，条件配置可能不同。给空表单保留明确的重读入口。
        if (fill && editing.value) throw new Error('仓库或分支已变化，请重新读取配置。')
        return
      }
      if (result.root !== root) throw new Error('工作树已变化，请关闭面板并刷新仓库。')
      identity.value = result
      checked = key
      if (fill && editing.value) {
        name.value = result.name
        email.value = result.email
      }
    } catch (cause) {
      if (request !== serial) return
      identity.value = null
      error.value = String(cause)
    } finally {
      if (request === serial) {
        loading.value = false
        reading = ''
      }
    }
  }

  /** 保存或焦点切换导致工作台暂时撤下仓库时保持表单，最终根目录变化则彻底清理。 */
  watch(projectKey, reset, { flush: 'sync' })
  watch(() => [ctx.active(), ctx.updating.value, ctx.repository.value, ctx.revision.value, editing.value, saving.value], () => {
    if (!ctx.active() || ctx.updating.value || saving.value) return
    const repo = ctx.repository.value
    if (!repo || (identity.value && identity.value.root !== repo.root)
      || (editing.value && editingRoot !== repo.root)) reset()
    if (!repo || editing.value) return
    const key = JSON.stringify([repo.root, repo.branch, ctx.revision.value])
    if (!needed.value) {
      checked = ''
      return
    }
    if (checked === key || reading === key) return
    void read(false)
  }, { immediate: true })

  /** 打开时重新核对来源，不将之前读到的令牌直接用于编辑。 */
  function open() {
    if (!ctx.active() || ctx.updating.value || !ctx.repository.value || saving.value || editing.value) return
    editingRoot = ctx.repository.value.root
    editing.value = true
    name.value = email.value = ''
    identity.value = null
    void read(true)
  }

  /** 关闭编辑不动提交说明，也不自动重试用户刚才的提交。 */
  function close() {
    if (saving.value) return
    if (loading.value) {
      ++serial
      loading.value = false
      reading = ''
    }
    if (!identity.value || error.value) checked = ''
    editing.value = false
    name.value = email.value = ''
  }

  /** 保存成功须核对工作树和读回值。配置被覆盖时保留表单并明确告知生效情况。 */
  async function save() {
    const previous = identity.value
    if (!canSave.value || !previous) return
    const request = ++serial
    const payload = { expected: previous.token, name: name.value, email: email.value }
    saving.value = true
    error.value = ''
    try {
      const result = await ctx.saveIdentity(previous.root, payload)
      if (request !== serial) return
      if (result.root !== previous.root) throw new Error('仓库已变化，请重新核对提交身份。')
      identity.value = result
      if (result.warning || result.name !== payload.name || result.email !== payload.email) {
        error.value = result.warning || '实际生效的身份与输入不一致，请检查 Git 配置。'
        return
      }
      editing.value = false
      name.value = email.value = ''
    } catch (cause) {
      if (request === serial) error.value = String(cause)
    } finally {
      if (request === serial) saving.value = false
    }
  }

  return { identity, needed, loading, saving, editing, error, name, email, missing, summary, invalid, canSave,
    open, read, close, save, reset }
}
