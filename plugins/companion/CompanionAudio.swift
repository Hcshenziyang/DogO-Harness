import AppKit
import AVFoundation
import Foundation

/// 一次识别或合成对应一个短生命周期进程。取消时终止推理，音频不经过文件或网络。
final class CompanionVoicePipe: @unchecked Sendable {
    private let engine = Process()
    private let lock = NSLock()
    private var cancelled = false

    static var binary: URL { Bundle.main.bundleURL.appendingPathComponent("Contents/MacOS/CitrusVoice") }
    static var resources: URL { Bundle.main.bundleURL.appendingPathComponent("Contents/Resources/Companion") }
    static var available: Bool { FileManager.default.isExecutableFile(atPath: binary.path) }

    func run(_ input: Data, args: [String], directory: URL, binary: URL = CompanionVoicePipe.binary) async throws -> Data {
        try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { continuation in
                DispatchQueue.global(qos: .userInitiated).async { [self] in
                    let destination = Pipe(), source = Pipe()
                    let writer = source.fileHandleForWriting
                    defer { try? writer.close() }
                    do {
                        _ = fcntl(writer.fileDescriptor, F_SETNOSIGPIPE, 1)
                        try lock.withLock {
                            if cancelled { throw CancellationError() }
                            engine.executableURL = binary
                            engine.currentDirectoryURL = directory
                            engine.environment = ["PATH": "/usr/bin:/bin", "LANG": "zh_CN.UTF-8"]
                            engine.arguments = args
                            engine.standardInput = source
                            engine.standardOutput = destination
                            engine.standardError = FileHandle.nullDevice
                            try engine.run()
                        }
                        try writer.write(contentsOf: input)
                        try writer.close()
                        let data = try destination.fileHandleForReading.readToEnd() ?? Data()
                        engine.waitUntilExit()
                        guard !lock.withLock({ cancelled }) else { throw CancellationError() }
                        guard engine.terminationStatus == 0 else { throw Problem(error: "本机语音引擎暂时不可用。") }
                        continuation.resume(returning: data)
                    } catch {
                        if engine.isRunning { engine.terminate() }
                        continuation.resume(throwing: error)
                    }
                }
            }
        } onCancel: { [self] in
            lock.withLock {
                cancelled = true
                if engine.isRunning { engine.terminate() }
            }
        }
    }

    static let greeting = "嗨，我是小柚。你先忙，想找人聊聊的时候，叫我就好啦。"
    static func render(_ text: String, voice: CompanionVoice, speed: Double) async throws -> Data {
        if text == greeting && voice == .sunny && speed == 1.08,
           let cached = try? Data(contentsOf: resources.appendingPathComponent("Hello.wav")) { return cached }
        return try await CompanionVoicePipe().run(Data(text.utf8),
            args: ["speak", String(voice.rawValue), String(speed)], directory: resources.appendingPathComponent("Voice"))
    }

    static func recognize(_ samples: Data, rate: Int) async throws -> String {
        let result = try await CompanionVoicePipe().run(samples, args: ["listen", String(rate)],
                                                       directory: resources.appendingPathComponent("Hearing"))
        let text = String(decoding: result, as: UTF8.self)
            .replacingOccurrences(of: #"<\|[^|]*\|>"#, with: "", options: .regularExpression)
            .trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { throw Problem(error: "没听清，再说一遍好吗？") }
        return text.replacingOccurrences(of: #"^(你好[，, ]?|嗨[，, ]?)?小(右|佑|优|又)(?=[，,！!？?。 ]|$)"#,
                                         with: "$1小柚", options: .regularExpression)
    }

    static func phrases(_ raw: String) -> [String] {
        let noCode = raw.replacingOccurrences(of: #"\x60{3}[\s\S]*?(\x60{3}|$)"#, with: "", options: .regularExpression)
            .replacingOccurrences(of: #"https?://[^\s，。！？]+"#, with: "链接", options: .regularExpression)
            .replacingOccurrences(of: #"[#*_>\x60~]"#, with: "", options: .regularExpression)
            .replacingOccurrences(of: "Agent", with: "助手", options: .caseInsensitive)
        let text = CompanionBook.normalized(noCode)
        if text == greeting { return [text] }
        var list = [String](), current = ""
        for char in text.prefix(550) {
            current.append(char)
            let first = list.isEmpty
            let breakHere = "。！？!?；".contains(char) || (first && "，、：,".contains(char) && current.count >= 9)
            if (breakHere && current.count >= (first ? 5 : 22)) || current.count >= (first ? 24 : 64) {
                list.append(current)
                current = ""
            }
        }
        if !current.isEmpty { list.append(current) }
        return list.filter { $0.contains { $0.isLetter || $0.isNumber } }
    }
}

/// 采集时只保留短暂的单声道缓冲。除非点过麦克风或开启语音聊天，否则不创建音频输入。
final class CompanionCapture: @unchecked Sendable {
    private let lock = NSLock()
    private var samples = Data()
    private var power: Double = 0
    private var voiced: Double = 0
    private var silence: Double = 0
    let rate: Int
    init(rate: Int) { self.rate = rate }

    func append(_ channel: UnsafePointer<Float>, count n: Int) {
        guard n > 0 else { return }
        var squared: Float = 0
        for i in 0..<n { squared += channel[i] * channel[i] }
        let value = sqrt(Double(squared) / Double(n))
        let duration = Double(n) / Double(rate)
        lock.withLock {
            guard samples.count < rate * 4 * 60 else { return }
            samples.append(UnsafeRawPointer(channel).assumingMemoryBound(to: UInt8.self), count: n * 4)
            power = min(1, value * 12)
            if value > 0.009 {
                voiced += duration
                silence = 0
            } else { silence += duration }
        }
    }

    var meter: (level: Double, heard: Bool, silence: Double, elapsed: Double) {
        lock.withLock { (power, voiced > 0.16, silence, Double(samples.count) / (4 * Double(rate))) }
    }
    func finish() -> Data { lock.withLock { defer { samples = Data() }; return samples } }
}

@MainActor
final class CompanionAudio: ObservableObject {
    enum Stage {
        case idle, asking, recording, decoding, preparing, speaking
        var label: String {
            switch self {
            case .idle: ""
            case .asking: "等待麦克风授权"
            case .recording: "在听你说"
            case .decoding: "正在辨认语音"
            case .preparing: "在准备声音"
            case .speaking: "正在说话"
            }
        }
    }
    @Published private(set) var stage: Stage = .idle
    @Published private(set) var level = 0.0
    @Published var issue: String?
    @Published private(set) var continuous = false
    private var turn: Task<Void, Never>?
    private var family: UUID?
    private var recorder: AVAudioEngine?
    private var capture: CompanionCapture?
    private var player: AVAudioPlayer?
    private var system: AVSpeechSynthesizer?
    var recognized: ((String, Bool) -> Void)?
    var active: Bool { stage != .idle }
    var playing: Bool { stage == .speaking || stage == .preparing }

    func stop(leaveCall: Bool = true) {
        family = nil
        turn?.cancel()
        turn = nil
        releaseInput()
        capture = nil
        player?.stop()
        player = nil
        system?.stopSpeaking(at: .immediate)
        system = nil
        if leaveCall { continuous = false }
        stage = .idle
        level = 0
    }

    private func releaseInput() {
        if let recorder {
            recorder.inputNode.removeTap(onBus: 0)
            recorder.stop()
            self.recorder = nil
        }
    }

    func listen(conversation: Bool) {
        stop()
        guard CompanionVoicePipe.available else { issue = "本次构建没有包含离线识别引擎。"; return }
        continuous = conversation
        issue = nil
        let key = UUID()
        family = key
        stage = .asking
        turn = Task { [weak self] in
            let granted = await AVCaptureDevice.requestAccess(for: .audio)
            guard let self, family == key, !Task.isCancelled else { return }
            guard granted else {
                stop()
                issue = "请在「系统设置 · 隐私与安全性 · 麦克风」中允许小柚使用麦克风。"
                return
            }
            // 首次系统授权可能让窗口短暂失焦。用户已切到其他应用时不再开麦。
            guard NSApp.isActive else { stop(); return }
            do {
                let engine = AVAudioEngine()
                let node = engine.inputNode
                let format = node.outputFormat(forBus: 0)
                guard format.sampleRate >= 8000, format.sampleRate <= 192000, format.channelCount > 0,
                      format.commonFormat == .pcmFormatFloat32, !format.isInterleaved else {
                    throw Problem(error: "没有可用的麦克风，请检查系统声音输入。")
                }
                let sink = CompanionCapture(rate: Int(format.sampleRate))
                if #available(macOS 27, *) {
                    try node.installAudioTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in
                        buffer.withUnsafeAudioBufferList { list in
                            guard let data = list.pointee.mBuffers.mData else { return }
                            let count = min(buffer.frameLength, Int(list.pointee.mBuffers.mDataByteSize) / 4)
                            sink.append(data.assumingMemoryBound(to: Float.self), count: count)
                        }
                    }
                } else {
                    node.installTap(onBus: 0, bufferSize: 1024, format: format) { buffer, _ in
                        if let data = buffer.floatChannelData?[0] { sink.append(data, count: Int(buffer.frameLength)) }
                    }
                }
                recorder = engine
                capture = sink
                engine.prepare()
                try engine.start()
                stage = .recording
                let start = Date()
                while !Task.isCancelled, family == key {
                    try await Task.sleep(for: .milliseconds(65))
                    let meter = sink.meter
                    level = meter.level
                    let duration = Date().timeIntervalSince(start)
                    if duration > 45 || (meter.heard && meter.silence > (conversation ? 1.1 : 1.8)) {
                        finishListening()
                        return
                    }
                    if !meter.heard && duration > 12 {
                        stop()
                        issue = "没有听到说话声，已关麦。"
                        return
                    }
                }
            } catch is CancellationError {
            } catch {
                if family == key { stop(); issue = error.localizedDescription }
            }
        }
    }

    func finishListening() {
        guard stage == .recording, let sink = capture else { return }
        turn?.cancel()
        releaseInput()
        capture = nil
        let samples = sink.finish()
        guard sink.meter.heard else { stop(); issue = "没有听到清楚的语音，已关麦。"; return }
        level = 0
        stage = .decoding
        let key = UUID()
        family = key
        turn = Task { [weak self] in
            do {
                let value = try await CompanionVoicePipe.recognize(samples, rate: sink.rate)
                guard let self, family == key, !Task.isCancelled else { return }
                stage = .idle
                recognized?(value, continuous)
            } catch {
                guard let self, family == key else { return }
                stop()
                issue = error.localizedDescription
            }
        }
    }

    func speak(_ text: String, voice: CompanionVoice, speed: Double, resume: Bool = false) {
        let again = resume && continuous
        stop(leaveCall: !again)
        issue = nil
        let chunks = CompanionVoicePipe.phrases(text)
        guard let first = chunks.first else { stop(); issue = "这里没有适合朗读的文字。"; return }
        let key = UUID()
        family = key
        stage = .preparing
        turn = Task { [weak self] in
            guard let self, family == key, !Task.isCancelled else { return }
            do {
                if voice == .apple || !CompanionVoicePipe.available {
                    try await systemSpeak(chunks.joined(), speed: speed)
                } else {
                    var audio = try await CompanionVoicePipe.render(first, voice: voice, speed: speed)
                    for next in chunks.dropFirst() {
                        try Task.checkCancellation()
                        async let prepared = CompanionVoicePipe.render(next, voice: voice, speed: speed)
                        try await play(audio)
                        audio = try await prepared
                    }
                    try await play(audio)
                }
                guard family == key, !Task.isCancelled else { return }
                if again {
                    try await Task.sleep(for: .milliseconds(300))
                    listen(conversation: true)
                } else { stop() }
            } catch {
                guard family == key else { return }
                stop()
                issue = "这次声音没播出来。可以在设置里切换系统女声。"
            }
        }
    }

    private func play(_ data: Data) async throws {
        try Task.checkCancellation()
        let audio = try AVAudioPlayer(data: data)
        audio.isMeteringEnabled = true
        guard audio.play() else { throw Problem(error: "找不到声音输出。") }
        player = audio
        stage = .speaking
        while audio.isPlaying {
            audio.updateMeters()
            level = min(1, pow(10.0, Double(audio.averagePower(forChannel: 0)) / 38.0))
            try await Task.sleep(for: .milliseconds(60))
        }
        try Task.checkCancellation()
        level = 0
        stage = .preparing
    }

    private func systemSpeak(_ text: String, speed: Double) async throws {
        let words = AVSpeechUtterance(string: text)
        let available = AVSpeechSynthesisVoice.speechVoices().filter { $0.language == "zh-CN" && $0.gender == .female }
        words.voice = available.max { $0.quality.rawValue < $1.quality.rawValue } ?? AVSpeechSynthesisVoice(language: "zh-CN")
        words.pitchMultiplier = 1.12
        words.rate = AVSpeechUtteranceDefaultSpeechRate * Float(speed)
        stage = .speaking
        let speaker = AVSpeechSynthesizer()
        system = speaker
        speaker.speak(words)
        repeat { try await Task.sleep(for: .milliseconds(90)) } while speaker.isSpeaking
    }
}
