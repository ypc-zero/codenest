import { describe, expect, it } from 'vitest'
import { diffRows } from './gitDiff'

/** 同时覆盖真实补丁中的元信息、块偏移和不应被着色的普通文本。 */
describe('工作树与历史差异预览', () => {
  it('分开计算不同块的增删行号，保留符号与原文', () => {
    const content = '--- a/app.ts\n+++ b/app.ts\n@@ -5,2 +9,2 @@\n--- 旧值\n+++ 新值\n 同一行\n@@ -12 +20 @@\n+新增'
    const rows = diffRows({ kind: 'patch', content })!
    expect(rows.map(row => row.text).join('\n')).toBe(content)
    expect(rows.map(row => row.kind)).toEqual(['', '', 'hunk', 'del', 'add', '', 'hunk', 'add'])
    expect(rows.map(row => row.number)).toEqual([undefined, undefined, undefined, 5, 9, 10, undefined, 20])
  })

  it('普通文件不解析符号，大量行回退到整体显示', () => {
    expect(diffRows({ kind: 'text', content: '+正文' })).toEqual([{ kind: '', number: 1, text: '+正文' }])
    expect(diffRows({ kind: 'patch', content: 'a\n'.repeat(1500) })).toBeNull()
  })
})
