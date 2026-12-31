import { effectScope, nextTick, ref } from 'vue'
import { afterEach, expect, it, vi } from 'vitest'
import { dockLimit, resourceDock, useGitResourceDock } from './useGitResourceDock'

/** 无需启动桌面程序，用独立响应式作用域模拟侧栏挂载和销毁。 */
const scope = () => effectScope()
let session = scope()
afterEach(() => {
  session.stop()
  session = scope()
  resourceDock.available = false
  vi.unstubAllGlobals()
})

/** 预置活动仓库，宽度由测试模拟网格测量结果。 */
function mount() {
  const active = ref('repo-a')
  resourceDock.available = true
  const dock = session.run(() => useGitResourceDock(() => active.value, ref()))!
  dock.limit.value = dockLimit(1400)
  return { active, ...dock }
}

it('首次保留项目，重启恢复主动选择，缩放与总览不覆盖宽度', async () => {
  let stored: string | null = null
  vi.stubGlobal('localStorage', { getItem: () => stored, setItem: (_: string, value: string) => { stored = value } })
  const dock = mount()
  expect(dock.shown.value).toBe(false)
  dock.select(true)
  dock.resize(350)
  await nextTick()
  expect(resourceDock.shown).toBe(true)
  dock.limit.value = dockLimit(1040)
  expect(dock.width.value).toBe(220)
  dock.active.value = ''
  await nextTick()
  expect(resourceDock.shown).toBe(false)
  session.stop()
  session = scope()
  const reopened = mount()
  expect(reopened.width.value).toBe(350)
  expect(reopened.shown.value).toBe(true)
  reopened.resize()
  expect(reopened.width.value).toBe(272)
})

it('临时覆盖关闭后归还焦点，切仓和普通目录不继承覆盖', async () => {
  const dock = mount()
  const focus = vi.fn()
  dock.trigger.value = { focus } as unknown as HTMLButtonElement
  dock.limit.value = dockLimit(1024)
  await nextTick()
  dock.select(true)
  await nextTick()
  expect(resourceDock.overlay && resourceDock.shown).toBe(true)
  resourceDock.close()
  await nextTick()
  expect(focus).toHaveBeenCalledWith({ preventScroll: true })
  dock.select(true)
  dock.active.value = 'repo-b'
  await nextTick()
  expect(resourceDock.shown).toBe(false)
  dock.limit.value = dockLimit(1400)
  await nextTick()
  expect(dock.shown.value).toBe(false)
  dock.select(true)
  resourceDock.available = false
  await nextTick()
  expect(resourceDock.shown).toBe(false)
})

it('偏好损坏或无法保存时仍可切换，收窄再放宽恢复资源', async () => {
  vi.stubGlobal('localStorage', { getItem: () => '{', setItem: () => { throw Error('空间不足') } })
  const dock = mount()
  await nextTick()
  expect(dock.shown.value).toBe(false)
  dock.select(true)
  dock.resize(999)
  expect(dock.width.value).toBe(480)
  dock.limit.value = dockLimit(800)
  await nextTick()
  expect(resourceDock.shown).toBe(false)
  dock.limit.value = dockLimit(1400)
  await nextTick()
  expect(resourceDock.shown).toBe(true)
})
