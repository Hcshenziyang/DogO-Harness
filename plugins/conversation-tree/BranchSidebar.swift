import SwiftUI

/// 展开按钮与会话标题分开，浏览树时不会切换正文或草稿。
struct BranchMarker: View {
    @EnvironmentObject private var expansion: ProjectExpansion
    let row: BranchLayout.Row
    let compact: Bool

    static func indent(_ depth: Int, compact: Bool) -> CGFloat {
        CGFloat(min(depth, compact ? 1 : 3)) * (compact ? 10 : 16)
    }

    var body: some View {
        if row.hasChildren || row.depth > 0 {
            let folded = expansion.foldedBranches.contains(row.id)
            HStack(spacing: 0) {
                if row.depth > 0 {
                    let indent = Self.indent(row.depth, compact: compact)
                    let step = Self.indent(1, compact: compact)
                    Path { path in
                        for level in row.guides {
                            let x = CGFloat(level) * step + step / 2
                            guard x < indent else { break }
                            path.move(to: CGPoint(x: x, y: -3))
                            path.addLine(to: CGPoint(x: x, y: 31))
                        }
                        let x = indent - step / 2
                        path.move(to: CGPoint(x: x, y: -3))
                        path.addLine(to: CGPoint(x: x, y: 10))
                        path.addQuadCurve(to: CGPoint(x: indent, y: 16), control: CGPoint(x: x, y: 16))
                    }
                    .stroke(Color.inkSecondary.opacity(0.27))
                    .frame(width: indent, height: 31)
                    .accessibilityHidden(true)
                }
                if row.hasChildren {
                    Button {
                        if folded { expansion.foldedBranches.remove(row.id) }
                        else { expansion.foldedBranches.insert(row.id) }
                    } label: {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 10, weight: .semibold))
                            .rotationEffect(.degrees(folded ? 0 : 90))
                            .motion(.disclosure, value: folded)
                            .frame(width: 18, height: 28).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .help(folded ? "展开支线" : "收起支线")
                    .accessibilityLabel((folded ? "展开支线 · " : "收起支线 · ") + row.chat.displayTitle)
                } else {
                    Circle().frame(width: 5, height: 5).frame(width: 18).accessibilityHidden(true)
                }
            }
            .foregroundStyle(row.onPath ? Color.clay : Color.inkSecondary)
        }
    }
}

struct BranchCount: View {
    let count: Int
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: 3) {
                Image(systemName: "arrow.triangle.branch")
                Text("\(count)").monospacedDigit()
            }
            .font(.caption2.weight(.medium))
            .foregroundStyle(Color.inkSecondary)
            .padding(.horizontal, 5).frame(height: 22)
            .background(Color.ink.opacity(0.045), in: Capsule())
        }
        .buttonStyle(.plain).fixedSize()
        .help("查看对话树").accessibilityLabel("查看对话树，\(count) 条支线")
    }
}
