import SwiftUI
import ImageIO

struct DraftImages: View {
    @EnvironmentObject var store: Workspace
    private var hint: String {
        if let model = store.guidanceTarget?.executionModel {
            return "引导时原图将发送给运行中的模型 " + model
        }
        return store.imageMode == "native" ? "原图将随对话发送给所选模型" : "当前模型无法读取图片，请切换模型或移除图片"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 10) {
                ForEach(Array(zip(store.draftImageIDs, store.draftImages)), id: \.0) { id, image in
                    AttachmentTile(source: .draft(image))
                        .overlay(alignment: .topTrailing) {
                            Button { store.removeImage(id) } label: {
                                Image(systemName: "xmark.circle.fill").symbolRenderingMode(.palette)
                                    .foregroundStyle(.white, .black.opacity(0.72))
                            }
                            .buttonStyle(PressFeedback()).disabled(store.sending).padding(3)
                            .accessibilityLabel("移除第 \((store.draftImageIDs.firstIndex(of: id) ?? 0) + 1) 张图片")
                        }
                        .transition(Motion.attachment)
                }
            }
            Text(hint).font(.caption).foregroundStyle(store.imageMode == nil ? Color.clay : Color.inkSecondary)
        }
    }
}

struct HistoryImages: View {
    let chat: Int
    let ids: [String]
    var body: some View {
        HStack(spacing: 6) {
            ForEach(ids.indices, id: \.self) { index in
                AttachmentTile(source: .stored(chat, ids[index]))
            }
        }
    }
}

private struct AttachmentTile: View {
    @EnvironmentObject var store: Workspace
    enum Source: Equatable {
        case draft(Data)
        case stored(Int, String)
    }
    let source: Source
    @LocalState private var enlarged = false
    @LocalState private var preview: NSImage?
    @LocalState private var thumbnail: CGImage?
    @LocalState private var failed = false

    private func bytes(preview: Bool = false) async throws -> Data {
        switch source {
        case .draft(let data): return data
        case .stored(let chat, let digest): return try await store.image(chat: chat, id: digest, preview: preview)
        }
    }

    var body: some View {
        Button {
            Task {
                do {
                    enlarged = false
                    preview = NSImage(data: try await bytes())
                }
                catch { store.report(error) }
            }
        } label: {
            ZStack {
                Color.mist
                if let thumbnail {
                    Image(decorative: thumbnail, scale: 1).resizable().scaledToFill()
                } else if failed {
                    Image(systemName: "photo.badge.exclamationmark")
                } else {
                    ProgressView().controlSize(.small)
                }
            }
            .frame(width: 74, height: 64)
            .clipShape(RoundedRectangle(cornerRadius: 10))
            .overlay(RoundedRectangle(cornerRadius: 10).stroke(Color.hairline))
        }
        .buttonStyle(.plain)
        .accessibilityLabel("查看原图")
        .task(id: source) {
            failed = false
            thumbnail = nil
            do {
                let image = try await ImageAttachment.preview(bytes(preview: true))
                guard !Task.isCancelled else { return }
                thumbnail = image
                failed = image == nil
            } catch { if !Task.isCancelled { failed = true } }
        }
        .sheet(isPresented: Binding(get: { preview != nil }, set: { if !$0 { preview = nil } })) {
            if let preview {
                VStack(alignment: .trailing) {
                    HStack {
                        Button(enlarged ? "适应窗口" : "原始尺寸") { enlarged.toggle() }
                        Button("关闭") { self.preview = nil }.keyboardShortcut(.cancelAction)
                    }
                    if enlarged {
                        ScrollView([.horizontal, .vertical]) { Image(nsImage: preview).fixedSize() }
                    } else {
                        Image(nsImage: preview).resizable().scaledToFit()
                    }
                }
                .padding().frame(width: 720, height: 540)
            }
        }
    }
}
