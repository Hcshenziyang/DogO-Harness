import AppKit
import UniformTypeIdentifiers
import ImageIO

struct TextAttachment: Codable, Equatable {
    let name: String
    let text: String

    init(_ url: URL) throws {
        let values = try url.resourceValues(forKeys: [.isRegularFileKey, .isSymbolicLinkKey, .fileSizeKey])
        guard values.isRegularFile == true, values.isSymbolicLink != true, (values.fileSize ?? Int.max) <= 40 * 1024 else {
            throw Problem(error: "请选择不超过 40 KiB 的普通文本文件。")
        }
        let data = try Data(contentsOf: url)
        guard data.count <= 40 * 1024, let text = String(data: data, encoding: .utf8), !data.contains(0) else {
            throw Problem(error: "只支持图片和 UTF-8 文本文件。")
        }
        self.name = url.lastPathComponent
        self.text = text
    }

    var content: String {
        let longest = text.split(whereSeparator: { $0 != "\u{60}" }).map(\.count).max() ?? 0
        let fence = String(repeating: "\u{60}", count: max(3, longest + 1))
        return "\n\n文件 \(name)\n\(fence)\n\(text)\n\(fence)\n"
    }
}

enum Attachment {
    case image(Data)
    case file(TextAttachment)
}

enum ImageAttachment {
    static let types: [UTType] = [.png, .jpeg, .tiff, .heic, .image]

    static func load(_ provider: NSItemProvider) async throws -> Data {
        guard case .image(let data) = try await item(provider) else { throw Problem(error: "请选择图片") }
        return data
    }

    // 输入框聚焦后 AppKit 文本编辑会先吞掉 ⌘V，onPasteCommand 不会触发，界面层靠这里接管剪贴板。
    // 只有图片/文件且没有文本时才接管；同时存在文本时保留普通文字粘贴行为。
    static func pasteboardProviders(_ paste: NSPasteboard) -> [NSItemProvider] {
        guard paste.string(forType: .string) == nil else { return [] }
        // 同一张截图常同时声明 PNG 和 TIFF，按优先级只取第一种，避免重复附件。
        for type in [UTType.png, .jpeg, .tiff, .heic] {
            guard let data = paste.data(forType: NSPasteboard.PasteboardType(type.identifier)) else { continue }
            let provider = NSItemProvider()
            provider.registerDataRepresentation(forTypeIdentifier: type.identifier, visibility: .all) { complete in
                complete(data, nil)
                return nil
            }
            return [provider]
        }
        guard let urls = paste.readObjects(forClasses: [NSURL.self], options: [.urlReadingFileURLsOnly: true]) as? [URL],
              let url = urls.first else { return [] }
        return [NSItemProvider(object: url as NSURL)]
    }

    static func item(_ provider: NSItemProvider) async throws -> Attachment {
        let file = provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
        // NSItemProvider 可以声明符合 public.image，但读取时必须请求具体的 PNG/TIFF 等类型。
        let formats = provider.registeredTypeIdentifiers.compactMap { UTType($0) }.filter { types.contains($0) || $0.conforms(to: .image) }
        // 截图浮窗可能同时提供像素和短暂有效的文件 URL。先取像素，不把路径当作正文。
        let preferred = [UTType.png, .jpeg, .tiff, .heic].first { formats.contains($0) }
        if let type = preferred ?? (file ? nil : formats.first) {
            do {
                return .image(try prepare(try await data(provider, as: type)))
            } catch {
                guard file else { throw error }
            }
        }
        guard file else { throw Problem(error: "请拖入本地图片或粘贴截图。") }
        let raw = try await data(provider, as: .fileURL)
        guard let url = URL(dataRepresentation: raw, relativeTo: nil), url.isFileURL else {
            throw Problem(error: "只支持本地图片文件。")
        }
        if UTType(filenameExtension: url.pathExtension)?.conforms(to: .image) != true {
            return .file(try TextAttachment(url))
        }
        let info = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey, .isSymbolicLinkKey])
        guard info.isRegularFile == true, info.isSymbolicLink != true, (info.fileSize ?? Int.max) <= 32 * 1024 * 1024 else {
            throw Problem(error: "请选择不超过 32 MiB 的普通图片文件。")
        }
        return .image(try prepare(Data(contentsOf: url)))
    }

    private static func data(_ provider: NSItemProvider, as type: UTType) async throws -> Data {
        try await withCheckedThrowingContinuation { reply in
            provider.loadDataRepresentation(forTypeIdentifier: type.identifier) { data, error in
                if let data { reply.resume(returning: data) }
                else { reply.resume(throwing: error ?? Problem(error: "无法载入附件。")) }
            }
        }
    }

    // 保留原始 PNG/JPEG；剪贴板 TIFF 和 HEIC 等格式转换为通用静态图。
    static func prepare(_ data: Data) throws -> Data {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
              let format = CGImageSourceGetType(source),
              let info = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
              let width = info[kCGImagePropertyPixelWidth] as? Int,
              let height = info[kCGImagePropertyPixelHeight] as? Int,
              max(width, height) <= 8192, width * height <= 20_000_000 else {
            throw Problem(error: "请选择有效的图片，最长边 8192 像素，最多 2000 万像素。")
        }
        if [UTType.png.identifier, UTType.jpeg.identifier].contains(format as String) { return data }
        guard let cg = thumbnail(source, size: max(width, height)),
              let png = NSBitmapImageRep(cgImage: cg).representation(using: .png, properties: [:]) else {
            throw Problem(error: "无法转换图片，请改用 PNG 或 JPEG。")
        }
        return png
    }

    // 不在 SwiftUI 的主线程解码原图；缩略图生成时完成解码，避免首次绘制时再解码。
    static func preview(_ data: Data) async -> CGImage? {
        guard !Task.isCancelled, let source = CGImageSourceCreateWithData(data as CFData, nil) else { return nil }
        return thumbnail(source, size: 200)
    }

    static func thumbnail(_ source: CGImageSource, size: Int) -> CGImage? {
        CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: size
        ] as CFDictionary)
    }
}
