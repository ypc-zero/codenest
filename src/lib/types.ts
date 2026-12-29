/** 项目资料；所有时间均为 Unix 毫秒，空工具标识表示继承全局。 */
export interface Project {
  /** 稳定标识。 */ id: string
  /** 目录名称。 */ name: string
  /** 真实绝对路径。 */ path: string
  /** 可编辑别名。 */ alias: string
  /** 可编辑说明。 */ description: string
  /** 所属分组。 */ groupId: string | null
  /** 是否收藏。 */ favorite: boolean
  /** 关联来源。 */ sourceIds: string[]
  /** 是否手动添加。 */ manual: boolean
  /** 最近检查的路径状态。 */ available: boolean
  /** 记录创建时间。 */ createdAt: number
  /** 资料修改时间。 */ updatedAt: number
  /** 最近成功打开时间。 */ lastOpened: number
  /** 项目默认编辑器。 */ editorId: string | null
  /** 项目默认终端。 */ terminalId: string | null
}
/** 来源目录和扫描规则，ignored 保存移除后需要忽略的路径。 */
export interface Source {
  /** 标识。 */ id: string
  /** 名称。 */ name: string
  /** 绝对路径。 */ path: string
  /** 启用扫描。 */ enabled: boolean
  /** 1～5 层。 */ depth: number
  /** 排除目录名称。 */ excludes: string[]
  /** 跳过隐藏项。 */ skipHidden: boolean
  /** 初次导入默认分组。 */ groupId: string | null
  /** 忽略项目路径。 */ ignored: string[]
  /** 最近一次完整成功的扫描时间，毫秒时间戳。0 表示没有完成记录。 */ lastScan: number
  /** 最近来源错误。 */ error: string
}
/** 单层分组，数组顺序决定导航顺序。 */
export interface Group { /** 稳定标识。 */ id: string; /** 显示名称。 */ name: string }
/** 编辑器、终端或其他可执行程序的配置。 */
export interface Tool {
  /** 标识。 */ id: string
  /** 显示名称。 */ name: string
  /** 工具用途。 */ kind: 'editor' | 'terminal' | 'other'
  /** 可执行文件或 PATH 命令。 */ program: string
  /** 独立参数模板。 */ args: string[]
  /** 工作目录模板。 */ cwd: string
  /** 是否可启动。 */ enabled: boolean
  /** 是否常用。 */ favorite: boolean
}
/** 用户全局偏好。 */
export interface Settings {
  /** 外观模式。 */ theme: 'light' | 'dark' | 'system'
  /** 默认编辑器。 */ editorId: string | null
  /** 默认终端。 */ terminalId: string | null
  /** 启动时后台刷新。 */ refreshOnStart: boolean
}
/** Rust 与前端共享的完整业务快照。 */
export interface Snapshot {
  /** 导出格式版本。 */ schemaVersion: number
  /** 项目集合。 */ projects: Project[]
  /** 来源集合。 */ sources: Source[]
  /** 分组集合。 */ groups: Group[]
  /** 工具集合。 */ tools: Tool[]
  /** 全局偏好。 */ settings: Settings
}
/** 后台扫描事件，不显示不准确的完成百分比。 */
export interface ScanProgress {
  /** 是否运行中。 */ running: boolean
  /** 来源名称。 */ source: string
  /** 访问数。 */ processed: number
  /** 新增数。 */ added: number
  /** 已有数。 */ existing: number
  /** 跳过数。 */ skipped: number
  /** 失败数。 */ failed: number
  /** 是否取消。 */ cancelled: boolean
  /** 具体错误。 */ error: string
}
/** 前端业务动作；字段名与 Rust 序列化协议保持一致。 */
export type Action =
  | { type: 'add_project'; path: string }
  | { type: 'save_project'; project: Project }
  | { type: 'repair_project'; id: string; path: string }
  | { type: 'remove_projects'; ids: string[] }
  | { type: 'batch_projects'; ids: string[]; change_group: boolean; group_id: string | null; favorite: boolean | null }
  | { type: 'save_source'; source: Source }
  | { type: 'remove_source'; id: string; remove_projects: boolean }
  | { type: 'restore_ignored'; id: string; path: string | null }
  | { type: 'save_group'; group: Group }
  | { type: 'remove_group'; id: string }
  | { type: 'move_group'; id: string; direction: number }
  | { type: 'save_tool'; tool: Tool }
  | { type: 'remove_tool'; id: string }
  | { type: 'move_tool'; id: string; direction: number }
  | { type: 'save_settings'; settings: Settings }
