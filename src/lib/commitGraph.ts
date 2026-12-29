/** Git 按拓扑顺序返回的提交。父提交列表保留 Git 的第一父提交顺序。 */
export interface GraphCommit {
  /** 当前提交的完整对象名，用于与前面行留下的连线精确匹配。 */
  oid: string
  /** 所有直接父提交的完整对象名，根提交为空数组。 */
  parents: readonly string[]
}

/** 一段连线在当前提交行中的起止位置，车道编号从左侧的零开始。 */
export interface CommitGraphLine {
  /** incoming 从上一行边界到节点；outgoing 从节点到下一行；through 从上边界穿过整行。 */
  part: 'incoming' | 'outgoing' | 'through'
  /** 连线在起点的车道。 */
  from: number
  /** 连线在终点的车道。 */
  to: number
  /** 同一条活动车道跨行使用同一编号，可在绘图时取调色板对应色。 */
  color: number
}

/** 当前提交节点及其所在行的全部连线，只包含渲染所需的布局数据。 */
export interface CommitGraphRow {
  /** 行对应的提交，用于与摘要及详情联动。 */
  oid: string
  /** 当前提交所在的车道。 */
  lane: number
  /** 当前节点的颜色编号。 */
  color: number
  /** 不重复的直接父提交数，用于区分根提交和合并提交。 */
  parentCount: number
  /** 本行上边缘、节点和下边缘占用的最大车道数。 */
  laneCount: number
  /** 当前行内的连续路径，从上到下与相邻行的同列边缘衔接。 */
  lines: CommitGraphLine[]
}

/** 下一行上边缘的一条活动车道，多条子提交路径可以汇入同一个父提交。 */
interface Lane {
  /** 向下遍历时等待遇到的父提交。 */
  target: string
  /** 车道在收拢、平移或翻页时保持的颜色编号。 */
  color: number
}

/** 相邻车道中心的像素间隔，首尾各预留半个间隔作为图形内边距。 */
export const graphLaneWidth = 16

/** 将一组提交使用的最大车道数转换为图形列宽，确保所有行左右对齐。 */
export function commitGraphWidth(laneCount: number): number {
  return Math.max(1, laneCount) * graphLaneWidth
}

/**
 * 创建一次历史遍历专属的布局。输入只需满足子提交在父提交之前，可连续追加任意页。
 * 页面之间只保留尚在追踪的父提交与配色，追加新页时无需重算或改动已绘制的行。
 */
export function createCommitGraph() {
  let lanes: Lane[] = []
  let nextColor = 0

  /** 布置一行：延续其他车道，将当前节点连到每个直接父提交，随后收拢空车道。 */
  function layout(commit: GraphCommit): CommitGraphRow {
    const existingLane = lanes.findIndex(item => item.target === commit.oid)
    // 新出现的分支尖端没有由上方进入的线，在现有车道右边开始。
    const lane = existingLane < 0 ? lanes.length : existingLane
    const color = lanes[lane]?.color ?? nextColor++
    const parents = [...new Set(commit.parents)]
    const next = lanes.filter((_, index) => index !== lane)
    const known = new Map(next.map(track => [track.target, track]))
    const newTracks: Lane[] = []
    const parentTracks = parents.map((parent, index) => {
      const active = known.get(parent)
      if (active) return active
      // 第一父提交通常延续当前车道，其他父提交用新颜色从节点分出。
      const track = { target: parent, color: index === 0 ? color : nextColor++ }
      newTracks.push(track)
      return track
    })
    // 新的父车道放在节点位置，其他活动车道保持相对顺序。
    next.splice(lane, 0, ...newTracks)
    const positions = new Map(next.map((track, index) => [track, index]))
    const lines: CommitGraphLine[] = lanes.map((track, index) =>
      index === lane
        ? { part: 'incoming', from: lane, to: lane, color }
        : { part: 'through', from: index, to: positions.get(track)!, color: track.color },
    )
    for (const track of parentTracks) {
      lines.push({ part: 'outgoing', from: lane, to: positions.get(track)!, color: track.color })
    }
    const laneCount = Math.max(lanes.length, lane + 1, next.length)
    lanes = next
    return { oid: commit.oid, lane, color, parentCount: parents.length, laneCount, lines }
  }

  /** 追加完整的新一页，顺序与输入逐项对应；切换历史筛选时应重新创建布局。 */
  function append(commits: readonly GraphCommit[]): CommitGraphRow[] {
    return commits.map(layout)
  }

  return { append }
}
