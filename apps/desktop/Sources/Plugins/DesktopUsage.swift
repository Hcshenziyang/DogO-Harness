import SwiftUI

struct UsageMeter: Decodable, Identifiable {
    let model: String, tokens: Int, requests: Int, estimated: Int, usd: Double?
    var id: String { model }
}

/// 宿主保留供应商编辑。用量汇总和单价输入由已编译插件贡献。
enum DesktopUsage {
    static var available: Bool {
        #if DOGO_PLUGIN_USAGE
        ClientFeatures.isVisible(.usage)
        #else
        false
        #endif
    }

    @ViewBuilder
    static func list(_ usage: [UsageMeter]) -> some View {
        #if DOGO_PLUGIN_USAGE
        UsagePlugin.list(usage)
        #else
        EmptyView()
        #endif
    }

    @ViewBuilder
    static func priceFields(input: Binding<Double>, output: Binding<Double>) -> some View {
        #if DOGO_PLUGIN_USAGE
        if available {
            UsagePlugin.priceFields(input: input, output: output)
        }
        #endif
    }
}
