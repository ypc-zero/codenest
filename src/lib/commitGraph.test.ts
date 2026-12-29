import { describe, expect, it } from 'vitest'
import { commitGraphWidth, createCommitGraph, type CommitGraphRow, type GraphCommit } from './commitGraph'

/** 构造一个提交，参数顺序等于 Git 对父提交的原始顺序。 */
function commit(oid: string, ...parents: string[]): GraphCommit {
  return { oid, parents }
}

/**
 * 从逐行绘图数据沿每段路径走到最终节点，核对所有子节点实际连到的父提交。
 * 同时检查穿行车道没有凭空出现，分页处的每条入线都匹配上一行的出口。
 */
function expectConnections(rows: CommitGraphRow[], commits: GraphCommit[]) {
  let boundary = new Map<number, string>()
  rows.forEach((row, index) => {
    const parents = [...new Set(commits[index].parents)]
    const exits = new Map<number, string>()
    let parentIndex = 0
    for (const line of row.lines) {
      expect(line.from).toBeLessThan(row.laneCount)
      expect(line.to).toBeLessThan(row.laneCount)
      if (line.part === 'incoming') {
        expect(boundary.get(line.from)).toBe(row.oid)
        expect(line.to).toBe(row.lane)
        boundary.delete(line.from)
        continue
      }
      let target: string
      if (line.part === 'through') {
        expect(boundary.has(line.from)).toBe(true)
        target = boundary.get(line.from)!
        boundary.delete(line.from)
      } else {
        expect(line.from).toBe(row.lane)
        target = parents[parentIndex++]
      }
      if (exits.has(line.to)) expect(exits.get(line.to)).toBe(target)
      exits.set(line.to, target)
    }
    expect(boundary.size).toBe(0)
    expect(parentIndex).toBe(parents.length)
    boundary = exits
  })
  expect(boundary.size).toBe(0)
}

describe('提交图车道', () => {
  it('直线从分支尖端开始，在根提交终止，不画出额外半截线', () => {
    const commits = [commit('B', 'A'), commit('A'), commit('独立根')]
    const rows = createCommitGraph().append(commits)
    expect(rows.map(row => row.lines.map(line => line.part))).toEqual([['outgoing'], ['incoming'], []])
    expect(rows.map(row => row.laneCount)).toEqual([1, 1, 1])
    expect(rows[0].color).toBe(rows[1].color)
    expectConnections(rows, commits)
  })

  it('分叉和合并可按任意边界翻页，上一页已显示的布局保持一致', () => {
    const commits = [commit('合并', '主线', '功能'), commit('功能', '共同祖先'), commit('主线', '共同祖先'), commit('共同祖先')]
    const whole = createCommitGraph().append(commits)
    expect(whole[0].parentCount).toBe(2)
    expect(whole[0].lines.map(line => line.to)).toEqual([0, 1])
    expect(whole[1].lane).toBe(1)
    expect(whole[2].lane).toBe(0)
    expectConnections(whole, commits)
    for (let split = 0; split <= commits.length; split++) {
      const graph = createCommitGraph()
      const first = graph.append(commits.slice(0, split))
      const snapshot = JSON.stringify(first)
      const second = graph.append(commits.slice(split))
      expect([...first, ...second]).toEqual(whole)
      expect(JSON.stringify(first)).toBe(snapshot)
    }
  })

  it('多父提交、另一条分支尖端和已有父车道的交叉各自到达正确节点', () => {
    const commits = [
      commit('八爪合并', 'A', 'B', 'C'), commit('另一分支', 'B', 'C'),
      commit('B', 'C', 'D'), commit('A', 'D'), commit('C', 'D'), commit('D'),
    ]
    const rows = createCommitGraph().append(commits)
    expect(rows[0].parentCount).toBe(3)
    expect(rows[1].lines.filter(line => line.part === 'through').length).toBe(3)
    expect(rows[1].lines.some(line => line.part === 'incoming')).toBe(false)
    expect(rows[1].lines.filter(line => line.part === 'outgoing').map(line => line.to)).toEqual([1, 2])
    expectConnections(rows, commits)
  })

  it('跨越多个互不相干的根提交时，只收拢已结束的车道', () => {
    const commits = [commit('A', 'R'), commit('B', 'Q'), commit('C', 'S'), commit('Q'), commit('S'), commit('R')]
    const rows = createCommitGraph().append(commits)
    expect(rows[3].lines.find(line => line.part === 'through' && line.from === 2)).toMatchObject({ to: 1, color: rows[2].color })
    expect(commitGraphWidth(rows[2].laneCount)).toBe(48)
    expectConnections(rows, commits)
  })
})
