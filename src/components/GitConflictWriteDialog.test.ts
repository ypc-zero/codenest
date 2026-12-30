import { describe, expect, it, vi } from 'vitest'
import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import type { ConflictReview } from '@/lib/gitConflictWrite'
import GitConflictWriteDialog from './GitConflictWriteDialog.vue'

/** 服务端渲染只替换 Portal 容器，沿用真实弹窗、按钮和差异渲染。 */
vi.mock('reka-ui', async original => {
  const { defineComponent } = await import('vue')
  /** 将弹窗留在渲染结果内，无需引入浏览器测试依赖。 */
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

describe('冲突文件差异确认', () => {
  it.each([false, true])('展示明确的方向、路径、风险和转义补丁，还原 %s', async restore => {
    /** 验证零字节、路径特殊字符和正文标签不会丢失或成为 HTML。 */
    const review: ConflictReview = {
      root: '临时工作树', path: '目录/甲&乙', backup: '管理目录/原件', ticket: '不可展示的票据',
      restore, beforeSize: 100, afterSize: 0, diff: { kind: 'patch', content: '@@ -1 +0,0 @@\n-<原文>' },
    }
    /** 单独确认，仅展示一种操作，不能通过表单隐式提交。 */
    const html = await renderToString(h(GitConflictWriteDialog, { review }))
    expect(html).toContain(restore ? '确认还原原件' : '确认写回')
    expect(html).not.toContain(restore ? '确认写回' : '确认还原原件')
    for (const label of ['取消', '100 B → 0 B', '临时工作树', '目录/甲&amp;乙', '管理目录/原件', '-&lt;原文&gt;',
      '这一个工作区文件', '不自动暂存', '仍未合并', '明文', 'Git 管理目录', '原位写入', '断电原子性']) {
      expect(html).toContain(label)
    }
    expect(html).not.toMatch(/不可展示的票据|<原文>|type="submit"/)
  })
})
