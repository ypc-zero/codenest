import { describe, expect, it } from 'vitest'
import { storageKey } from './storage'

describe('CodeNest 本机偏好迁移', () => {
  it('保留旧版资料，重复启动不覆盖新版值', () => {
    const values = new Map<string, string>()
    const storage = {
      /** 与浏览器一致，缺失键返回 null。 */
      getItem: (key: string) => values.get(key) ?? null,
      /** 仅写入测试内存，避免触碰用户配置。 */
      setItem: (key: string, value: string) => { values.set(key, value) },
    }
    for (const name of ['appearance-v1', 'git-split-v1', 'preview-v1'] as const) {
      const old = `fast-project-${name}`
      values.set(old, '280')
      const key = storageKey(name, storage)
      expect(key).toBe(`codenest-${name}`)
      expect(values.get(key)).toBe('280')
      values.set(key, '320')
      expect(values.get(storageKey(name, storage))).toBe('320')
      expect(values.get(old)).toBe('280')
    }
  })
})
