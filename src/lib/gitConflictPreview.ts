/** 仅供开发浏览器检查冲突文件。所有内容均为内存样本，不访问工作树和远端。 */
import type { GitConflictDetail, GitConflictStage, GitDiff, GitRepository } from './git'
import { previewRepository } from './gitPreview'

/** 用可区分的演示标识表示每个索引版本，空字符串也保留为真实的空文本。 */
function stage(number: GitConflictStage['stage'], id: string, content: string | GitDiff): GitConflictStage {
  return {
    stage: number, mode: '100644', oid: id.repeat(5),
    preview: typeof content === 'string' ? { kind: 'text', content } : content,
  }
}

/** 此路径在第 2 阶段发生改名，便于核对长路径在窄栏的显示和复制。 */
const renamedPath = 'docs/使用指南/项目管理与工作台/快捷键及多窗口操作说明.md'
/** 两侧修改的二进制文件仅携带提示，不模拟任何原始字节。 */
const binary: GitDiff = { kind: 'binary', content: '二进制文件无法预览文本。' }
/** 同时提供组合补丁、改名与删除、两侧新增和二进制，验证各类预览的默认选择。 */
const samples: GitConflictDetail[] = [
  {
    path: 'src/layout.css', code: 'UU', renames: [], renameNote: null,
    stages: [
      stage(1, '54c7bd19', '.panel {\n  gap: 8px;\n  display: grid;\n  padding: 4px;\n}'),
      stage(2, 'a303ae4b', '.panel {\n  gap: 6px;\n  display: grid;\n  padding: 6px;\n}'),
      stage(3, 'de1d335b', '.panel {\n  gap: 10px;\n  display: grid;\n  padding: 8px;\n}'),
    ],
    working: {
      kind: 'patch',
      content: [
        'diff --cc src/layout.css', '@@@ -1,5 -1,5 +1,17 @@@', '  .panel {',
        '++<<<<<<< HEAD', ' +  gap: 6px;', '++||||||| base', '++  gap: 8px;', '++=======',
        '+   gap: 10px;', '++>>>>>>> feature/layout', '    display: grid;',
        '++<<<<<<< HEAD', ' +  padding: 6px;', '++||||||| base', '++  padding: 4px;',
        '++=======', '+   padding: 8px;', '++>>>>>>> feature/layout', '  }',
      ].join('\n'),
    },
    // 与桌面解析器一致，两个块均使用 diff3，保留文件末行无换行的状态。
    draft: {
      token: 'layout-demo',
      blocks: [
        { line: 2, before: '.panel {\n', first: '  gap: 6px;\n', second: '  gap: 10px;\n', base: '  gap: 8px;\n' },
        { line: 10, before: '  display: grid;\n', first: '  padding: 6px;\n', second: '  padding: 8px;\n', base: '  padding: 4px;\n' },
      ],
      tail: '}',
    },
  },
  {
    path: renamedPath, code: 'UD', renameNote: null,
    draftNote: '此路径存在修改与删除冲突，没有可供逐块试选的标记。',
    stages: [stage(1, '5cc7f591', '# 快捷键'), stage(2, '8697f832', '# 快捷键\n\n按 Ctrl + Tab 切换项目。')],
    working: { kind: 'notice', content: '工作区与第 2 阶段相同，当前没有可显示的组合差异。' },
    renames: [{ stage: 2, from: 'docs/快捷键.md', to: renamedPath }],
  },
  {
    path: 'docs/更新记录.md', code: 'AA', renames: [], renameNote: '无法核实两侧历史中的改名。',
    draftNote: '工作区未找到完整的冲突标记，请查看各阶段内容。',
    stages: [stage(2, 'e69de29b', ''), stage(3, 'be890c31', '# 更新记录')],
    working: { kind: 'notice', content: '当前没有可显示的组合差异。' },
  },
  {
    path: 'assets/图标.png', code: 'UU', renames: [], renameNote: null,
    draftNote: '二进制文件不支持逐块试选。',
    stages: [stage(1, '9a05a42b', binary), stage(2, '2ccad340', binary), stage(3, '14fd6e3e', binary)],
    working: binary,
  },
]

/** 不改动公共样例。保留同一文件的普通两层改动和未跟踪文件，额外附加未解决路径。 */
export function conflictRepository(): GitRepository {
  /** 其他工作台菜单仍按公共样例的根目录、分支和空写入令牌识别只读演示。 */
  const repo = previewRepository()
  return {
    ...repo,
    changes: [...repo.changes, ...samples.map(({ path }) => ({
      path, layer: 'unstaged' as const, status: 'U', originalPath: null,
    }))],
  }
}

/** 只查找示例清单里的原始路径，不接受任意文件名或回退到桌面命令。 */
export function conflictDetail(path: string): GitConflictDetail {
  /** 与改动列表同源的只读样本，未知路径按已失效处理。 */
  const detail = samples.find(item => item.path === path)
  if (!detail) throw new Error('当前演示中没有这个冲突文件，请刷新改动列表。')
  return detail
}
