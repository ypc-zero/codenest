import type { GitDiff } from './git'

/** 差异可视行。删除使用原文件行号，新增和上下文使用新文件行号，元信息不标行号。 */
interface DiffRow {
  /** 本行完整的 Git 原文，包括符号，复制时不混入行号。 */ text: string
  /** 普通、增加、删除或块头。 */ kind: '' | 'add' | 'del' | 'hunk'
  /** 元信息行没有磁盘行号。 */ number?: number
}

/** 对小补丁逐行标记，长文本交给单个 pre 渲染以控制节点数量。 */
export function diffRows(diff: GitDiff): DiffRow[] | null {
  if (!diff.content || (diff.kind !== 'patch' && diff.kind !== 'text')) return null
  const lines = diff.content.split('\n', 1501)
  if (lines.length > 1500) return null
  let oldLine = 0
  let newLine = 0
  let inHunk = false
  return lines.map((text, index) => {
    if (diff.kind === 'text') return { text, kind: '', number: index + 1 }
    const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(text)
    if (match) {
      oldLine = Number(match[1])
      newLine = Number(match[2])
      inHunk = true
      return { text, kind: 'hunk' }
    }
    if (text.startsWith('diff --git ')) inHunk = false
    if (inHunk) {
      if (text.startsWith('-')) return { text, kind: 'del', number: oldLine++ }
      if (text.startsWith('+')) return { text, kind: 'add', number: newLine++ }
      if (text.startsWith(' ')) {
        oldLine++
        return { text, kind: '', number: newLine++ }
      }
    }
    return { text, kind: '' }
  })
}
