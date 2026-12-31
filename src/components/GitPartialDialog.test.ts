import { h } from 'vue'
import { renderToString } from 'vue/server-renderer'
import { describe, expect, it, vi } from 'vitest'
import type { DiscardReview } from '@/lib/gitDiscard'
import type { PartialReview } from '@/composables/useGitPartial'
import GitPartialDialog from './GitPartialDialog.vue'

/** 只替换传送容器，检查真实模板的转义、危险按钮、差异方向和操作隔离。 */
vi.mock('reka-ui', async original => {
  const { defineComponent } = await import('vue')
  const portal = defineComponent({ inheritAttrs: false, setup: (_, { slots }) => () => slots.default?.() })
  return { ...await original<typeof import('reka-ui')>(), DialogPortal: portal }
})

describe('选区核对弹窗', () => {
  it.each([false, true])('实际覆盖补丁单独只读展示，方向为还原 %s', async restore => {
    const review: DiscardReview = {
      path: '甲&乙.txt', root: '工作目录', backup: '管理目录/备份', restore, key: '内部键', ticket: '内部票据',
      beforeSize: 21, afterSize: 0, diff: { kind: 'patch', content: '@@ -1 +0,0 @@\n-<原始内容>' },
    }
    const html = await renderToString(h(GitPartialDialog, { review, scope: '整文件' }))
    for (const text of ['甲&amp;乙.txt', '工作目录', '明文备份', '管理目录/备份', '覆盖磁盘', '暂存区保持不变',
      '当前磁盘 21 B → ' + (restore ? '还原' : '丢弃') + '后 0 B', '-&lt;原始内容&gt;', 'btn danger',
      restore ? '确认还原' : '确认丢弃', restore ? '还原丢弃前的文件' : '丢弃未暂存改动 · 整文件']) {
      expect(html).toContain(text)
    }
    expect(html).not.toMatch(/内部键|内部票据|<原始内容>|确认暂存|type="submit"|type="checkbox"/)
    expect(html.indexOf('data-review-cancel')).toBeLessThan(html.indexOf('data-discard-confirm'))
  })

  it('读取时仅能取消，暂存与取消暂存仍只预览选中的行', async () => {
    const waiting = await renderToString(h(GitPartialDialog, { review: undefined }))
    expect(waiting).toContain('尚未覆盖磁盘文件')
    expect(waiting).not.toContain('data-discard-confirm')
    for (const removing of [true, false]) {
      const review: PartialReview = { path: '文件', removing, diff: { kind: 'patch', content: '-旧\n+新' },
        selection: { readonly: true, selected: new Set([1]), controls: new Map(), focus: 1,
          rows: [{ kind: 'del', text: '-旧' }, { kind: 'add', text: '+新' }] } }
      const html = await renderToString(h(GitPartialDialog, { review }))
      expect(html).toContain(removing ? '确认取消暂存' : '确认暂存')
      expect(html).toContain('+新')
      expect(html).not.toMatch(/-旧|覆盖磁盘|data-discard-confirm/)
    }
  })
})
