import AppKit
import SwiftUI

@MainActor
final class Updater: ObservableObject {
    static let shared=Updater()
    @Published var busy=false
    @Published var status=""
    @Published var pending: URL?
    private var installed=false
    static let repository="https://github.com/Hcshenziyang/DogO-Harness"
    private static let api="https://api.github.com/repos/Hcshenziyang/DogO-Harness/releases/latest"
    private var version:String { Bundle.main.object(forInfoDictionaryKey:"CFBundleShortVersionString") as? String ?? "0.0.0" }

    struct Release:Decodable {
        let tag_name:String, draft:Bool, prerelease:Bool
        struct Asset:Decodable { let name:String, browser_download_url:URL, size:Int }
        let assets:[Asset]
    }
    func check(automatic:Bool=false) async {
        guard !busy,!installed else { return }
        if automatic {
            guard UserDefaults.standard.bool(forKey:"automaticUpdates"),
                  Date().timeIntervalSince1970-UserDefaults.standard.double(forKey:"lastUpdateCheck")>86400 else { return }
        }
        busy=true
        defer { busy=false }
        do {
            let (data,response)=try await URLSession.shared.data(from:URL(string:Self.api)!)
            if (response as? HTTPURLResponse)?.statusCode==404 {status="暂无正式发布版本";return}
            guard (response as? HTTPURLResponse)?.statusCode==200 else {throw Problem(error:"无法获取发布信息")}
            let release=try JSONDecoder().decode(Release.self,from:data)
            let tag=release.tag_name
            guard !release.draft && !release.prerelease && tag.hasPrefix("v"),
                  BuildVersion.components(String(tag.dropFirst())) != nil else {throw Problem(error:"发布版本格式无效")}
            UserDefaults.standard.set(Date().timeIntervalSince1970,forKey:"lastUpdateCheck")
            let next=String(tag.dropFirst())
            guard BuildVersion.newer(next,than:version) else {status="当前已是最新版本 \(version)";return}
            let app=Bundle.main.bundleURL
            guard app.path=="/Applications/DogO.app",
                  let team=try? await Task.detached(priority: .utility, operation: { try Self.releaseTeam(app) }).value else {
                pending=nil
                status="发现新版本 \(next)，请从源码重新构建并安装"
                return
            }
            pending=URL(string:Self.repository+"/releases/tag/"+tag)
            status="发现新版本 \(next)"
            #if arch(arm64)
            let arch="arm64"
            #else
            let arch="x86_64"
            #endif
            let name="DogO-\(next)-\(arch).dmg"
            guard let asset=release.assets.first(where:{ $0.name==name }),
                  asset.browser_download_url.absoluteString==Self.repository+"/releases/download/"+tag+"/"+name,
                  asset.size>0,asset.size<300_000_000 else { throw Problem(error:"此版本没有匹配本机架构的正式安装包") }
            if !automatic {
                let alert=NSAlert()
                alert.messageText="更新 DogO 至 \(next)？"
                alert.informativeText="验证开发者签名和公证后安装。当前任务继续，重新打开应用后生效。"
                alert.addButton(withTitle:"下载并安装")
                alert.addButton(withTitle:"稍后")
                guard alert.runModal() == .alertFirstButtonReturn else { return }
            }
            let (image,reply)=try await URLSession.shared.download(from:asset.browser_download_url)
            defer { try? FileManager.default.removeItem(at:image) }
            guard (reply as? HTTPURLResponse)?.statusCode==200,
                  try image.resourceValues(forKeys:[.fileSizeKey]).fileSize==asset.size else {throw Problem(error:"更新包下载不完整")}
            try await Task.detached { try Self.install(image,version:next,team:team,app:app) }.value
            status="已安装 \(next)，重新打开后生效"
            installed=true
            pending=nil
        } catch { status=error.localizedDescription }
    }

    nonisolated private static func run(_ executable:String,_ args:[String]) throws ->String {
        let process=Process(),pipe=Pipe()
        process.executableURL=URL(fileURLWithPath:executable)
        process.arguments=args
        process.standardOutput=pipe
        process.standardError=pipe
        try process.run()
        let data=pipe.fileHandleForReading.readDataToEndOfFile()
        process.waitUntilExit()
        if process.terminationStatus != 0 { throw Problem(error:"更新包验证或安装失败，已保留现有版本") }
        return String(decoding:data,as:UTF8.self)
    }

    nonisolated private static func releaseRequirement(team: String) -> String {
        "anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists and certificate leaf[subject.OU] = \"\(team)\""
    }

    nonisolated private static func verifyReleaseApp(_ app: URL, requirement: String) throws {
        let appRequirement = requirement + #" and identifier "dev.dogoharness.desktop" and info[CFBundleIdentifier] = "dev.dogoharness.desktop""#
        _ = try run("/usr/bin/codesign", ["--verify", "--deep", "--strict", "-R=" + appRequirement, app.path])
    }

    nonisolated private static func releaseTeam(_ app:URL) throws ->String {
        let info=try run("/usr/bin/codesign",["-dv","--verbose=4",app.path])
        guard let row=info.split(separator:"\n").first(where:{$0.hasPrefix("TeamIdentifier=")}),
              row.dropFirst(15).count==10, row.dropFirst(15).allSatisfy({$0.isLetter || $0.isNumber}) else {throw Problem(error:"当前应用没有正式团队签名")}
        let team = String(row.dropFirst(15))
        try verifyReleaseApp(app, requirement: releaseRequirement(team: team))
        return team
    }

    nonisolated private static func install(_ image:URL,version:String,team:String,app:URL) throws {
        let fm=FileManager.default
        let volume=fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let folder=app.deletingLastPathComponent().appendingPathComponent(".dogo-update-"+UUID().uuidString)
        try fm.createDirectory(at:folder,withIntermediateDirectories:false,attributes:[.posixPermissions:0o700])
        defer {try? fm.removeItem(at:folder)}
        try fm.createDirectory(at:volume,withIntermediateDirectories:false,attributes:[.posixPermissions:0o700])
        defer { _=rmdir(volume.path) }
        let signed=releaseRequirement(team: team)
        _=try run("/usr/bin/codesign",["--verify","--strict","-R="+signed,image.path])
        _=try run("/usr/bin/hdiutil",["attach","-readonly","-nobrowse","-noautoopen","-mountpoint",volume.path,image.path])
        defer { _=try? run("/usr/bin/hdiutil",["detach",volume.path]) }
        let candidate=folder.appendingPathComponent("DogO.app")
        let source=volume.appendingPathComponent("DogO.app")
        guard try source.resourceValues(forKeys:[.isSymbolicLinkKey]).isSymbolicLink==false else {throw Problem(error:"无效的安装包")}
        _=try run("/usr/bin/ditto",[source.path,candidate.path])
        try verifyReleaseApp(candidate, requirement: signed)
        _=try run("/usr/sbin/spctl",["--assess","--type","execute",candidate.path])
        guard let bundle=Bundle(url:candidate), bundle.object(forInfoDictionaryKey:"CFBundleShortVersionString") as? String==version,
              let current=Bundle(url:app)?.object(forInfoDictionaryKey:"CFBundleShortVersionString") as? String,
              BuildVersion.newer(version,than:current) else {throw Problem(error:"版本不匹配，未替换当前应用")}
        try verifyReleaseApp(app, requirement: signed)
        guard renamex_np(candidate.path,app.path,UInt32(RENAME_SWAP))==0 else {throw Problem(error:"应用目录不可写，未替换当前应用")}
    }
}

struct UpdateCommands: Commands {
    @ObservedObject var updater=Updater.shared
    @AppStorage("automaticUpdates") private var automatic=false
    var body: some Commands {
        CommandGroup(after:.appInfo) {
            Button("检查更新…") { Task { await updater.check() } }.disabled(updater.busy)
            Toggle("自动检查并安装签名更新",isOn:$automatic)
            if !updater.status.isEmpty { Text(updater.status) }
            if let url=updater.pending { Button("打开发行页面") { NSWorkspace.shared.open(url) } }
        }
    }
}
