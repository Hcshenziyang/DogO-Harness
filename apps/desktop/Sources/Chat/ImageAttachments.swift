import SwiftUI
import ImageIO

struct DraftImages: View {
    @EnvironmentObject var store: Workspace
    private var hint: String {
        if let model = store.guidanceTarget?.running_model {
            return store.models.first { $0.id == model }?.image_mode == "native"
                ? "引导时原图将发送给运行中的模型 " + model : "引导时运行中的模型可按需调用本地图片工具"
        }
        switch store.imageMode {
        case "native": return "原图将随对话发送给所选模型"
        case "ocr": return "本机 OCR · 模型可按需读取文字，看不到原图"
        case nil: return "当前模型无法读取图片，请切换模型或移除图片"
        default: return "模型可按需调用本地图片工具"
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 10) {
                ForEach(store.draftImages.indices, id: \.self) { index in
                    AttachmentTile(source: .draft(store.draftImages[index]))
                        .overlay(alignment: .topTrailing) {
                            Button { store.draftImages.remove(at: index) } label: {
                                Image(systemName: "xmark.circle.fill").symbolRenderingMode(.palette)
                                    .foregroundStyle(.white, .black.opacity(0.72))
                            }
                            .buttonStyle(.plain).disabled(store.sending).padding(3)
                            .accessibilityLabel("移除第 \(index + 1) 张图片")
                        }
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

    private func bytes() async throws -> Data {
        switch source {
        case .draft(let data): return data
        case .stored(let chat, let digest): return try await store.image(chat: chat, id: digest)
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
                let raw = try await bytes()
                guard !Task.isCancelled else { return }
                if let source = CGImageSourceCreateWithData(raw as CFData, nil) {
                    thumbnail = ImageAttachment.thumbnail(source, size: 200)
                }
                failed = thumbnail == nil
            } catch { failed = true }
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
