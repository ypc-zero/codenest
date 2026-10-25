import { ref } from 'vue'

/** 全局轻量确认框配置，复用可访问 Dialog 而非阻塞式浏览器对话框。 */
export interface PromptOptions {
  /** 标题。 */ title: string
  /** 影响说明。 */ description: string
  /** 是否显示文本输入。 */ input?: boolean
  /** 输入初始值。 */ value?: string
  /** 确认文案。 */ confirm?: string
  /** 是否属于破坏管理记录的操作。 */ danger?: boolean
}
/** 当前确认对话框，空值表示关闭。 */
export const prompt = ref<PromptOptions | null>(null)
/** 当前用户输入，与业务数据隔离。 */
export const promptValue = ref('')
/** 只允许一个确认请求，替换时取消前一个。 */
let resolvePrompt: ((result: string | null) => void) | null = null

/** 打开确认或命名对话框，取消返回 null。 */
export function ask(options: PromptOptions): Promise<string | null> {
  resolvePrompt?.(null)
  prompt.value = options; promptValue.value = options.value ?? ''
  return new Promise(resolve => { resolvePrompt = resolve })
}

/** 提交或取消当前对话框；空命名不能提交。 */
export function finishPrompt(accept: boolean) {
  if (accept && prompt.value?.input && !promptValue.value.trim()) return
  resolvePrompt?.(accept ? prompt.value?.input ? promptValue.value.trim() : 'confirmed' : null)
  resolvePrompt = null; prompt.value = null
}
