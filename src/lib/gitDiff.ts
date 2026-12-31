import type { GitDiff } from './git'

/** 差异可视行。普通删除使用原文件行号，组合差异只有工作区中的实际行才标行号。 */
export interface DiffRow {
  /** 本行完整的 Git 原文，包括符号，复制时不混入行号。 */ text: string
  /** 空串表示元数据或普通文本，只有普通补丁的增删行允许参与选择。 */ kind: '' | 'context' | 'add' | 'del' | 'hunk'
  /** 普通补丁从零开始的块序号，包含块头及上下文。组合差异始终只读。 */ hunk?: number
  /** 完整补丁中的零基行下标，包含文件头；与原文件和新文件的显示行号无关。 */ patchLine?: number
  /** 元信息行没有磁盘行号。 */ number?: number
}

/** 对小补丁逐行标记，长文本交给单个 pre 渲染以控制节点数量。 */
export function diffRows(diff: GitDiff): DiffRow[] | null {
  if (!diff.content || (diff.kind !== 'patch' && diff.kind !== 'text')) return null
  const lines = diff.content.split('\n', 1501)
  if (lines.length > 1500) return null
  let oldLine = 0
  let newLine = 0
  /** 每遇到一个普通块头才推进，避免把文件头的加减号识别成正文。 */
  let hunk = -1
  /** 每行包含的比较标记列数。0 表示元数据，1 为普通补丁，2 为未合并索引的组合补丁。 */
  let columns: 0 | 1 | 2 = 0
  return lines.map((text, index) => {
    if (diff.kind === 'text') return { text, kind: '', number: index + 1 }
    /** 组合块的前两段是阶段 2、3 各自的范围，最后一段才是工作区范围。 */
    const combined = /^@@@ -\d+(?:,\d+)? -\d+(?:,\d+)? \+(\d+)(?:,\d+)? @@@/.exec(text)
    if (combined) {
      newLine = Number(combined[1])
      columns = 2
      return { text, kind: 'hunk' }
    }
    /** 普通补丁继续分别计算原文件和新文件行号。 */
    const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(text)
    if (match) {
      oldLine = Number(match[1])
      newLine = Number(match[2])
      columns = 1
      return { text, kind: 'hunk', hunk: ++hunk }
    }
    if (/^diff --(?:git|cc|combined) /.test(text)) columns = 0
    if (columns === 2) {
      // “-” 所在行只存在于一侧或两侧索引中，不能为它伪造工作区行号。
      // 两个前缀均保留在原文里，用户可以逐列辨认差异来自哪个阶段。
      switch (text.slice(0, 2)) {
        case '--': case '- ': case ' -': return { text, kind: 'del' }
        case '++': case '+ ': case ' +': return { text, kind: 'add', number: newLine++ }
        case '  ': return { text, kind: '', number: newLine++ }
      }
    }
    if (columns === 1) {
      if (text.startsWith('-')) return { text, kind: 'del', number: oldLine++, hunk, patchLine: index }
      if (text.startsWith('+')) return { text, kind: 'add', number: newLine++, hunk, patchLine: index }
      if (text.startsWith(' ')) {
        oldLine++
        return { text, kind: 'context', number: newLine++, hunk }
      }
    }
    return { text, kind: '' }
  })
}
