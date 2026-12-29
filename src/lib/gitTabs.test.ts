import { describe, expect, it } from 'vitest'
import type { GitRepository } from './git'
import { describeGitTab, summarizeGitTab, updateGitTabs, type GitTabStatus } from './gitTabs'

/** 一份暂存补丁和一份工作区补丁属于同一文件，另一个文件尚未跟踪。 */
const sample: GitRepository = {
  root: '工作树', branch: '功能/入口', headState: 'branch', writeToken: '版本',
  changes: [
    { layer: 'staged', path: '说明', originalPath: null, status: 'A' },
    { layer: 'unstaged', path: '说明', originalPath: null, status: 'M' },
    { layer: 'untracked', path: '新文档', originalPath: null, status: '?' },
  ],
}

describe('已打开的仓库标签', () => {
  it('按文件去重并保留完整分支提示，空仓库和分离 HEAD 各有说明', () => {
    const status = summarizeGitTab(sample, 1)
    expect(status.changed).toBe(2)
    expect(describeGitTab(status)).toContain('功能/入口，2 个文件有未提交改动')
    expect(describeGitTab({ ...status, headState: 'unborn', changed: 0 })).toContain('尚无提交')
    expect(describeGitTab({ ...status, headState: 'detached' })).toContain('分离 HEAD')
    expect(describeGitTab()).toBe('')
  })

  it('同树摘要以稍晚开始的读取为准，其他工作树、入口错误和改换路径彼此隔离', () => {
    const tabs = new Map<string, GitTabStatus>()
    const old = summarizeGitTab(sample, 1)
    const latest = { ...old, sequence: 3, branch: '发布' }
    const peer = { ...old, sequence: 2, root: '关联工作树' }
    updateGitTabs(tabs, '父项目', old)
    updateGitTabs(tabs, '其他', peer)
    updateGitTabs(tabs, '子目录', latest)
    expect(tabs.get('父项目')).toEqual(latest)
    updateGitTabs(tabs, '迟到的子目录', old)
    expect(tabs.get('迟到的子目录')).toEqual(latest)
    expect(tabs.get('其他')).toEqual(peer)
    updateGitTabs(tabs, '子目录', null)
    expect(tabs.has('子目录')).toBe(false)
    expect(tabs.get('父项目')).toEqual(latest)
    updateGitTabs(tabs, '父项目', { ...peer, sequence: 4 })
    expect(tabs.get('其他')?.sequence).toBe(4)
    expect(tabs.get('迟到的子目录')?.sequence).toBe(3)
  })
})
