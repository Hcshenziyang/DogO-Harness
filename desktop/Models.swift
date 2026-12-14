import Foundation

struct Agent: Codable, Identifiable {
    let id: Int, name: String, model: String
    var revision: Int?, instructions: String?, memory: String?
    var preferences: AssistantPreferences?
    var role: String?
    var has_workflow: Bool?
    var supportsFlow: Bool { preferences.map { $0.auto_split || !$0.workflow.isEmpty } ?? has_workflow ?? false }
    var localModel: String? {
        model.hasPrefix("omlx/") ? String(model.dropFirst("omlx/".count)) : nil
    }
    var displayName: String { name + " · " + (localModel ?? model) }
}
struct Project: Codable, Identifiable {
    let id: Int, name: String, workspace_root: String?
}
struct FileWorkspace: Codable, Identifiable { let id: Int, root: String }
struct ProjectSpaces: Codable { let workspaces: [FileWorkspace] }
struct Chat: Codable, Identifiable {
    let id: Int, title: String, default_agent_id: Int, project_id: Int?
    var parent_call_id: String?
}
struct CommandResult: Codable {
    let stdout: String?, stderr: String?, exit_code: Int?, error: String?, truncated: Bool?
}
struct Message: Codable {
    let role: String, content: String, agent_id: Int?
    let result: CommandResult?
}
struct CommandRequest: Codable, Identifiable, Equatable {
    let id: Int, command: String, directory: String, pending: Bool
    var isolated: Bool?, agent_id: Int?, background: Bool?, target: String?
}
struct Inference: Codable, Equatable {
    let model: String
    var effort = ""
    var quick = false
}
struct Turn: Codable, Identifiable, Equatable {
    let id: Int, agent_id: Int, status: String, message: String
    var workspace_id: Int?
    var workflow: Bool?
    var inference: Inference?
    var partial: String?
    var command: CommandRequest?
}
struct Failure: Codable { let id: Int, message: String, error: String, agent_id: Int; var workspace_id: Int?; var workflow: Bool?; var inference: Inference? }
struct ProgressState: Codable {
    var turns: [Turn]
    let last_failure: Failure?
}
struct History: Codable {
    var earlier: Int?
    var messages: [Message]
    let conversation: Chat
    var children: [Chat]?
    var progress: ProgressState
}
struct Agents: Codable { let agents: [Agent], default_agent_id: Int }
struct Projects: Codable { let projects: [Project] }
struct Chats: Codable { let conversations: [Chat] }
struct Problem: LocalizedError, Codable {
    let error: String
    var errorDescription: String? { error }
}


struct ActivityList: Decodable { let tasks: [LiveTask] }
struct LiveTask: Decodable, Identifiable {
    let id: Int, status: String, chat: Chat, agent_id: Int
    let kind: String?, name: String?, pending: Bool, stage: Int?
    let participants: [Int]
}
struct RunHistory: Decodable { let runs: [SavedRun] }
struct SavedRun: Decodable, Identifiable {
    let id: Int
    let message: String
    let status: String
    let steps: [SavedStep]
    var has_proposals: Bool?
    var has_changes: Bool?
    let error: String?
}
struct ModelUsage: Decodable {
    let input: Int?, output: Int?, total: Int?
    let tokens: Int, estimated: Bool, retries: Int, model: String, usd: Double?
}
struct SavedStep: Decodable {
    var usage: ModelUsage?
    var wait_ms: Int?
    var duration_ms: Int?
    let agent_id: Int?
    let call_id: String?
    let detail: String?
    let result: String?
    let kind: String
    let name: String
    let status: String
}

struct Server: Decodable, Identifiable {
    let id: Int, revision: Int, name: String, connected: Bool
    let profile_key: String, type: String, can_reconnect: Bool
    var max_concurrency: Int?
    var auto_reconnect: Bool?
    let tools: [String], enabled_tools: [String], unavailable_tools: [String]
}
struct Servers: Decodable { let servers: [Server] }


struct ModelChoice: Decodable, Identifiable { let id: String, label: String, efforts: [String] }
struct AssistantPreferences: Codable {
    var role = ""
    var effort = ""
    var quick = false
    var history_turns = 0
    var summarize = false
    var project_notes = false
    var personal_notes = false
    var history_mode = "same"
    var context_kib = 0
    var step_limit = 0
    var git_worktrees = false
    var resolver: Int?
    var max_depth = 0
    var max_parallel = 0
    var timeout_seconds = 0
    var token_limit = 0
    var skill_mode = "auto"
    var skills = Set<String>()
    var teammates: Set<Int>?
    var workflow = [WorkflowStage]()
    var auto_split = false
    var verification = ""
    var preview_only = false
    var share_dialogue = false
}
struct WorkflowStage: Codable, Identifiable {
    private enum CodingKeys: String, CodingKey { case agent_id, task, read_only, parallel, depends_on, workspace_id }
    let id = UUID()
    var agent_id: Int
    var task: String
    var read_only: Bool
    var parallel: Bool?
    var depends_on: [Int]?
    var workspace_id: Int?
}
struct SkillInfo: Decodable, Identifiable {
    var id: String { name }
    var name: String
    var global: Bool { name.hasPrefix("global/") }
    let path: String, description: String
    var body: String?, version: String?, revision: String?, issue: String?
    var requires: [String]?
    var dependencies: Set<String> {
        Set((requires ?? []).map { (global ? "global/" : "") + $0.prefix { $0 != "@" } })
    }
}
struct SkillCatalog: Decodable { let skills: [SkillInfo] }
struct AssistantTools: Codable {
    var revision = 0
    var echo = true
    var memory_update = false
    var read_file = false
    var write_file = false
    var delegate_task = false
    var run_command = false
    var auto_directory_queries = false
}
struct ModelChoices: Decodable { let models: [ModelChoice]; var warning: String? }

struct ProjectAccess: Decodable {
    var rules: Rules
    let effective: AssistantTools
    let grants: [Grant]
    struct Rules: Codable {
        var revision: Int
        var read_file, write_file, memory_update, delegate_task, run_command, echo, mcp, sandbox: Bool
        var child_commands, child_mcp: Bool
        var allow_commands: [String]
        var execution: String
        var transfer: [String]
    }
    struct Grant: Decodable, Identifiable {
        let id: Int, workspace_id: Int, scope: String, command: String, expires_at: Int, isolated: Bool
    }
}

enum BuildVersion {
    static func components(_ version:String) -> [Int]? {
        let pieces=version.split(separator:".",omittingEmptySubsequences:false)
        guard pieces.count==3, pieces.allSatisfy({ !$0.isEmpty && $0.allSatisfy(\.isNumber) }),
              pieces.compactMap({Int($0)}).count==3 else { return nil }
        return pieces.compactMap{ Int($0) }
    }
    static func newer(_ candidate:String,than current:String)->Bool {
        guard let left=components(candidate),let right=components(current) else { return false }
        return right.lexicographicallyPrecedes(left)
    }
}
