import type { Action, Snapshot } from './types'

/** 浏览器仅用于界面预览，示例数据与桌面真实数据库完全隔离。 */
export function previewData(): Snapshot {
  const names = ['fast-project', 'order-service', 'admin-console', 'design-kit', 'notes', 'scripts', 'docs-site', 'legacy-tools']
  const aliases = names.map(() => '')
  const descriptions = ['本地项目管理与快捷打开', '订单接口与业务处理', '内部管理系统', '通用界面组件与设计规范', '日常学习与技术记录', '常用工具与自动化脚本', '项目使用说明与开发指南', '']
  return {
    schemaVersion: 1,
    groups: [{ id: 'work', name: '工作项目' }, { id: 'personal', name: '个人项目' }, { id: 'open', name: '开源项目' }],
    projects: names.map((name, i) => ({ id: `demo-${i}`, name, alias: aliases[i], description: descriptions[i], path: `E:\\Code\\${name}`, groupId: ['personal', 'work', 'work', 'open', 'personal', null, 'open', null][i], favorite: i < 3, sourceIds: ['demo-source'], manual: false, available: i !== 7, createdAt: 0, updatedAt: 0, lastOpened: Date.now() - i * 3600_000, editorId: null, terminalId: null })),
    sources: [{ id: 'demo-source', name: '本地项目', path: 'E:\\Code', enabled: true, depth: 1, excludes: ['.git', 'node_modules', 'target', 'dist', '.venv'], skipHidden: true, groupId: null, ignored: [], lastScan: 0, error: '' }],
    tools: [
      { id: 'vscode', name: 'VSCode', kind: 'editor', program: 'C:\\Apps\\VSCode\\Code.exe', args: ['{project_path}'], cwd: '{project_path}', enabled: true, favorite: true },
      { id: 'cursor', name: 'Cursor', kind: 'editor', program: '', args: ['{project_path}'], cwd: '{project_path}', enabled: false, favorite: false },
      { id: 'pwsh', name: 'PowerShell 7', kind: 'terminal', program: 'pwsh.exe', args: ['-NoExit'], cwd: '{project_path}', enabled: true, favorite: true },
    ], settings: { theme: 'system', editorId: 'vscode', terminalId: 'pwsh', refreshOnStart: false },
  }
}

/** 预览模式仅支持界面资料编辑；文件系统与程序启动必须在桌面端验证。 */
export function previewAction(current: Snapshot, action: Action): Snapshot {
  const next: Snapshot = structuredClone(current)
  switch (action.type) {
    case 'save_project': next.projects = next.projects.map(p => p.id === action.project.id ? action.project : p); break
    case 'batch_projects': {
      // 全选万条记录时，每条项目只做一次集合查询。
      const ids = new Set(action.ids)
      for (const project of next.projects) {
        if (!ids.has(project.id)) continue
        if (action.change_group) project.groupId = action.group_id
        if (action.favorite !== null) project.favorite = action.favorite
      }
      break
    }
    case 'remove_projects': {
      const ids = new Set(action.ids)
      // 与桌面端相同，移除后将路径登记到所有关联来源。
      for (const project of next.projects) {
        if (!ids.has(project.id)) continue
        for (const source of next.sources) {
          if (project.sourceIds.includes(source.id) && !source.ignored.includes(project.path)) source.ignored.push(project.path)
        }
      }
      next.projects = next.projects.filter(project => !ids.has(project.id))
      break
    }
    case 'save_source': {
      // 浏览器只保存示例规则，绝不模拟本机路径可用性检查或执行扫描。
      const source = action.source
      const saved = next.sources.find(s => s.id === source.id)
      if (!saved) throw new Error('请在桌面应用中添加目录')
      if (next.sources.some(s => s.id !== source.id && s.path === source.path)) throw new Error('此来源目录已经存在')
      if (!source.name.trim() || !source.path.trim()) throw new Error('来源名称和目录路径不能为空')
      Object.assign(saved, source, { ignored: saved.ignored, lastScan: saved.lastScan, error: saved.error })
      break
    }
    case 'restore_ignored': {
      const source = next.sources.find(s => s.id === action.id)
      if (!source) throw new Error('来源不存在')
      source.ignored = action.path === null ? [] : source.ignored.filter(p => p !== action.path)
      break
    }
    case 'remove_source': {
      next.sources = next.sources.filter(s => s.id !== action.id)
      if (action.remove_projects) {
        next.projects = next.projects.filter(p => p.manual || !p.sourceIds.includes(action.id) || p.sourceIds.length > 1)
      }
      for (const project of next.projects) project.sourceIds = project.sourceIds.filter(id => id !== action.id)
      break
    }
    case 'save_settings': next.settings = action.settings; break
    case 'save_group': {
      if (!action.group.name.trim() || next.groups.some(g => g.id !== action.group.id && g.name === action.group.name.trim())) throw new Error('分组名称不能为空或重复')
      const index = next.groups.findIndex(g => g.id === action.group.id)
      if (index < 0) next.groups.push(action.group); else next.groups[index] = action.group
      break
    }
    case 'remove_group': next.groups = next.groups.filter(g => g.id !== action.id); next.projects.forEach(p => { if (p.groupId === action.id) p.groupId = null }); next.sources.forEach(s => { if (s.groupId === action.id) s.groupId = null }); break
    case 'save_tool': { const index = next.tools.findIndex(t => t.id === action.tool.id); if (index < 0) next.tools.push(action.tool); else next.tools[index] = action.tool; break }
    case 'remove_tool': next.tools = next.tools.filter(t => t.id !== action.id); if (next.settings.editorId === action.id) next.settings.editorId = null; if (next.settings.terminalId === action.id) next.settings.terminalId = null; next.projects.forEach(p => { if (p.editorId === action.id) p.editorId = null; if (p.terminalId === action.id) p.terminalId = null }); break
    case 'move_group': case 'move_tool': { const list = action.type === 'move_group' ? next.groups : next.tools; const index = list.findIndex(item => item.id === action.id); const target = index + action.direction; if (index >= 0 && target >= 0 && target < list.length) [list[index], list[target]] = [list[target], list[index]]; break }
    default: throw new Error('此功能需要在 Tauri 桌面应用中使用')
  }
  return next
}
