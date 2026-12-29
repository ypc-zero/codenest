/** 更名后沿用原有数据格式，仅迁移工作台实际使用的三个存储键。 */
type Preference = 'appearance-v1' | 'git-split-v1' | 'preview-v1'

/**
 * 首次访问时复制同源旧值，后续始终以 CodeNest 设置为准。
 * 禁止存储或写入失败时仍允许启动，旧值保留供下次重试。
 */
export function storageKey(name: Preference, storage?: Pick<Storage, 'getItem' | 'setItem'>): string {
  const key = `codenest-${name}`
  try {
    const target = storage ?? window.localStorage
    if (target.getItem(key) === null) {
      const previous = target.getItem(`fast-project-${name}`)
      if (previous !== null) target.setItem(key, previous)
    }
  } catch { /* 由各设置项沿用自身的存储失败处理。 */ }
  return key
}
