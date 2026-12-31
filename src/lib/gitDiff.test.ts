import { describe, expect, it } from 'vitest'
import { diffRows } from './gitDiff'

/** 同时覆盖真实补丁中的元信息、块偏移和不应被着色的普通文本。 */
describe('工作树与历史差异预览', () => {
  it('分开计算不同块的增删行号，保留符号与原文', () => {
    const content = '--- a/app.ts\n+++ b/app.ts\n@@ -5,2 +9,2 @@\n--- 旧值\n+++ 新值\n 同一行\n@@ -12 +20 @@\n+新增'
    const rows = diffRows({ kind: 'patch', content })!
    expect(rows.map(row => row.text).join('\n')).toBe(content)
    expect(rows.map(row => row.kind)).toEqual(['', '', 'hunk', 'del', 'add', 'context', 'hunk', 'add'])
    expect(rows.map(row => row.hunk)).toEqual([undefined, undefined, 0, 0, 0, 0, 1, 1])
    expect(rows.flatMap(row => row.patchLine ?? [])).toEqual([3, 4, 7])
    expect(rows.map(row => row.number)).toEqual([undefined, undefined, undefined, 5, 9, 10, undefined, 20])
  })

  it('组合补丁按两列判断增删，只给工作区实际存在的行编号', () => {
    const content = [
      'diff --cc 说明.txt', '--- a/说明.txt', '+++ b/说明.txt',
      '@@@ -4,4 -6,4 +9,4 @@@', '- 第一侧移除', ' -第二侧移除', '--两侧都有',
      '  上下文', ' +第一侧保留', '+ 第二侧保留', '++两侧均没有',
      '@@@ -18 -20 +30 @@@ function', '  +正文前缀', '\\ No newline at end of file',
      'diff --git a/file b/file', '--- a/file', '+++ b/file', '@@ -3 +4 @@', '-删除', '+新增',
    ].join('\n')
    const rows = diffRows({ kind: 'patch', content })!
    expect(rows.map(row => row.text).join('\n')).toBe(content)
    expect(rows.map(row => row.kind)).toEqual([
      '', '', '', 'hunk', 'del', 'del', 'del', '', 'add', 'add', 'add',
      'hunk', '', '', '', '', '', 'hunk', 'del', 'add',
    ])
    expect(rows.flatMap(row => row.number ?? [])).toEqual([9, 10, 11, 12, 30, 3, 4])
    expect(diffRows({ kind: 'text', content })!.every(row => !row.kind)).toBe(true)
  })

  it('普通文件不解析符号，大量行回退到整体显示', () => {
    expect(diffRows({ kind: 'text', content: '+正文' })).toEqual([{ kind: '', number: 1, text: '+正文' }])
    expect(diffRows({ kind: 'patch', content: 'a\n'.repeat(1500) })).toBeNull()
  })
})
