import SwiftUI

enum UsagePlugin {
    static func list(_ usage: [UsageMeter]) -> some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 12) {
                SurfaceCard {
                    VStack(alignment: .leading, spacing: 8) {
                        SectionHeading(
                            title: "本月模型用量 · UTC",
                            subtitle: "模型未提供用量时按请求和回复大小估算。费用根据填写的单价估算，实际扣费以供应商为准。"
                        )
                        if usage.isEmpty {
                            Text("本月暂无模型请求").font(.callout).foregroundStyle(Color.inkSecondary).padding(.top, 4)
                        } else {
                            ForEach(usage) { item in
                                if item.id != usage.first?.id { Divider().overlay(Color.hairline) }
                                HStack {
                                    Text(item.model).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                                    Spacer()
                                    Text("\(item.requests) 次调用").foregroundStyle(Color.inkSecondary)
                                    Text((item.estimated > 0 ? "约 " : "") + "\(item.tokens.formatted()) tokens")
                                    if let usd = item.usd {
                                        StatusPill(text: String(format: "≈ $%.5f", usd), tint: .clay)
                                    }
                                }
                                .font(.callout.monospacedDigit())
                                .padding(.vertical, 4)
                            }
                        }
                    }
                }
            }.padding(2)
        }
    }

    static func priceFields(input: Binding<Double>, output: Binding<Double>) -> some View {
        HStack {
            LabeledContent("输入") { TextField("0", value: input, format: .number) }
            LabeledContent("输出") { TextField("0", value: output, format: .number) }
            Text("美元 / 百万 tokens").font(.caption).foregroundStyle(Color.inkSecondary)
        }
    }
}
