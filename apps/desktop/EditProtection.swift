import SwiftUI

/// 子页只上报是否有修改。表单、密钥和待执行动作不进入全局状态。
struct EditedForm: PreferenceKey {
    static let defaultValue = false
    static func reduce(value: inout Bool, nextValue: () -> Bool) {
        let edited = nextValue()
        value = value || edited
    }
}

struct DiscardRequest {
    let proceed: () -> Void
}

extension Binding where Value == DiscardRequest? {
    func check(_ edited: Bool, then action: @escaping () -> Void) {
        if edited { wrappedValue = DiscardRequest(proceed: action) }
        else { action() }
    }
}

extension View {
    func confirmDiscard(_ request: Binding<DiscardRequest?>) -> some View {
        alert("放弃未保存的修改？", isPresented: Binding(
            get: { request.wrappedValue != nil },
            set: { if !$0 { request.wrappedValue = nil } }
        ), presenting: request.wrappedValue) { pending in
            Button("继续编辑", role: .cancel) {}
            Button("放弃修改", role: .destructive, action: pending.proceed)
        } message: { _ in
            Text("离开后，本页尚未保存的修改将丢失。")
        }
    }
}
