import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'
import type { GitChange, GitDiff } from './git'
import { diffRows } from './gitDiff'
import { checkedLines, nextPartialFocus, partialControls, partialRanges, partialUnavailable } from './gitPartial'

/** 普通修改作为对照，其余状态只替换场景有关的字段。 */
const change: GitChange = { path: '测试.txt', originalPath: null, status: 'M', layer: 'unstaged' }

describe('精细暂存的补丁坐标', () => {
  it('从临时仓库读取含 CRLF、无末尾换行和相同正文的两个块，按增删行精确定位', () => {
    const root = mkdtempSync(join(tmpdir(), 'codenest-partial-'))
    /** 仅使用新建目录里的索引，避免继承外层 Git 仓库的目录或索引设置。 */
    const env = { ...process.env }
    for (const key of Object.keys(env)) if (/^GIT_/i.test(key)) delete env[key]
    const git = (...args: string[]) => execFileSync('git', ['-c', 'core.autocrlf=false', '-c', 'core.safecrlf=false', ...args],
      { cwd: root, encoding: 'utf8', env })
    try {
      git('init', '--quiet')
      const path = join(root, change.path)
      const middle = Array.from({ length: 12 }, (_, i) => '上下文' + i)
      writeFileSync(path, ['旧行', ...middle, '旧行'].join('\r\n'))
      git('add', '--', change.path)
      writeFileSync(path, ['新行', ...middle, '新行'].join('\r\n'))
      const content = git('diff', '--no-color', '--no-ext-diff', '--no-textconv', '--unified=3', '--', change.path)
      const rows = diffRows({ kind: 'patch', content })!
      const controls = partialControls(rows)
      const [first, minus, plus, second, lastMinus, lastPlus] = [...controls.keys()]
      expect(rows.map(row => row.text).join('\n')).toBe(content)
      expect(rows[minus].text).toBe('-旧行\r')
      expect(rows[lastPlus].text).toBe('+新行')
      expect(controls.size).toBe(6)
      expect(controls.get(first)?.lines).toEqual([minus, plus])
      expect(controls.get(second)?.lines).toEqual([lastMinus, lastPlus])
      expect(lastPlus - lastMinus).toBe(2)
      expect(checkedLines([minus, plus], new Set([plus]))).toBe('mixed')
      expect(partialRanges(new Set([lastPlus, minus, plus]))).toEqual([
        { start: minus, end: plus + 1 }, { start: lastPlus, end: lastPlus + 1 },
      ])
      expect(nextPartialFocus(controls, plus, 'ArrowDown')).toBe(second)
      expect(nextPartialFocus(controls, lastPlus, 'ArrowUp')).toBe(lastMinus)
      expect(nextPartialFocus(controls, second, 'Home')).toBe(first)
      expect(nextPartialFocus(controls, first, 'End')).toBe(lastPlus)
      expect(nextPartialFocus(controls, lastPlus, 'ArrowDown')).toBe(lastPlus)
    } finally {
      rmSync(root, { recursive: true, force: true })
    }
  })

  it.each([
    ['D', 'patch', '删除'], ['R', 'patch', '重命名'], ['U', 'patch', '冲突'],
    ['M', 'binary', '二进制'], ['M', 'large', '过大'], ['?', 'text', '已跟踪'],
  ] as const)('对状态 %s、预览 %s 显示具体限制', (status, kind, expected) => {
    const diff: GitDiff = { kind, content: '@@ -1 +1 @@\n-a\n+b' }
    expect(partialUnavailable({ ...change, status }, diff, diffRows(diff))).toContain(expected)
  })

  it('已暂存新增文件可以逐行退回，组合补丁、元信息和超长差异保持只读', () => {
    const diff: GitDiff = { kind: 'patch', content: '@@ -0,0 +1 @@\n+新文件' }
    expect(partialUnavailable({ ...change, status: 'A', layer: 'staged' }, diff, diffRows(diff))).toBe('')
    for (const content of ['@@@ -1 -1 +1 @@@\n++组合', '--- a\n+++ b', '+a\n'.repeat(1500)]) {
      const patch = { ...diff, content }
      expect(partialUnavailable(change, patch, diffRows(patch))).toBeTruthy()
    }
  })
})
