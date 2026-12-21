import AppKit
import UniformTypeIdentifiers
import ImageIO

enum ImageAttachment {
    static let types: [UTType] = [.png, .jpeg, .tiff, .heic, .image]

    static func load(_ provider: NSItemProvider) async throws -> Data {
        let file = provider.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
        // NSItemProvider 可以声明符合 public.image，但读取时必须请求具体的 PNG/TIFF 等类型。
        let formats = provider.registeredTypeIdentifiers.compactMap { UTType($0) }.filter { types.contains($0) || $0.conforms(to: .image) }
        guard let type = file ? UTType.fileURL : (formats.first { $0 == .png || $0 == .jpeg } ?? formats.first) else {
            throw Problem(error: "请拖入本地图片或粘贴截图。")
        }
        let raw: Data = try await withCheckedThrowingContinuation { reply in
            provider.loadDataRepresentation(forTypeIdentifier: type.identifier) { data, error in
                if let data { reply.resume(returning: data) }
                else { reply.resume(throwing: error ?? Problem(error: "无法载入图片。")) }
            }
        }
        if !file { return try prepare(raw) }
        guard let url = URL(dataRepresentation: raw, relativeTo: nil), url.isFileURL else {
            throw Problem(error: "只支持本地图片文件。")
        }
        let info = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey, .isSymbolicLinkKey])
        guard info.isRegularFile == true, info.isSymbolicLink != true, (info.fileSize ?? Int.max) <= 32 * 1024 * 1024 else {
            throw Problem(error: "请选择不超过 32 MiB 的普通图片文件。")
        }
        return try prepare(Data(contentsOf: url))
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

    static func thumbnail(_ source: CGImageSource, size: Int) -> CGImage? {
        CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: size
        ] as CFDictionary)
    }
}
