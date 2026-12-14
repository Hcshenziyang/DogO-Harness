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
    let messages: [Message], conversation: Chat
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
    let error: String?
}
struct SavedStep: Decodable {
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
    let tools: [String], enabled_tools: [String], unavailable_tools: [String]
}
struct Servers: Decodable { let servers: [Server] }


struct ModelChoice: Decodable, Identifiable { let id: String, label: String, efforts: [String] }
struct AssistantPreferences: Codable {
    var role = ""
    var effort = ""
    var quick = false
    var history_turns = 0
    var history_mode = "same"
    var context_kib = 0
    var step_limit = 0
    var skill_mode = "auto"
    var skills = Set<String>()
    var teammates: Set<Int>?
    var workflow = [WorkflowStage]()
    var auto_split = false
    var share_dialogue = false
}
struct WorkflowStage: Codable, Identifiable {
    private enum CodingKeys: String, CodingKey { case agent_id, task, read_only, parallel }
    let id = UUID()
    var agent_id: Int
    var task: String
    var read_only: Bool
    var parallel: Bool?
}
struct SkillInfo: Decodable, Identifiable {
    var id: String { name }
    let name: String, path: String, description: String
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
