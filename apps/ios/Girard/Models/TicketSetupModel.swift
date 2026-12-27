import Foundation
import GirardKit
import Observation

/// Who works on a ticket, as New ticket and Edit ticket pick it. Starts
/// with what the computer would use; a choice here stays with the ticket.
@MainActor @Observable final class TicketSetupModel {
    let host: HostModel
    let projectId: String
    /// Nil for a new ticket.
    let ticketId: String?
    private(set) var options: TicketOptions?
    private(set) var setup = TicketSetup()

    init(host: HostModel, projectId: String, ticketId: String? = nil) {
        self.host = host
        self.projectId = projectId
        self.ticketId = ticketId
    }

    func load() async {
        guard host.hasWork, host.canWrite, options == nil else { return }
        let reply = try? await host.request(.ticketOptions(projectId: projectId, ticketId: ticketId))
        if case .ticketOptions(let options)? = reply {
            self.options = options
            setup = options.setup
        }
    }

    /// What to send: nil while it's still what the computer picked.
    var picked: TicketSetup? {
        guard let options, setup != options.setup else { return nil }
        return setup
    }

    var agent: AgentOption? { options?.agents.first { $0.id == setup.agent } }

    /// The harness it runs on: the agent's own, or the custom one.
    var harness: HarnessOption? {
        let id = agent?.harness ?? setup.harness
        return options?.harnesses.first { $0.id == id }
    }

    /// The custom model picked, if no agent is.
    var model: ModelOption? {
        guard setup.agent == nil, let ref = setup.model else { return nil }
        return harness?.models.first { $0.ref == ref }
    }

    /// The pill's words: the agent's name, or the model's.
    var name: String {
        agent?.name ?? model?.name ?? setup.model?.id ?? harness?.name ?? "Choose who works on it"
    }

    var modes: [ModeOption] { harness?.modes ?? [] }

    /// The mode's name; without one the computer picks.
    var modeName: String { modes.first { $0.id == setup.mode }?.label ?? "Default" }

    func choose(agent: AgentOption) {
        setup.agent = agent.id
        setup.harness = agent.harness
        setup.model = nil
        fitMode()
    }

    func choose(model: ModelRef, harness: HarnessOption) {
        setup.agent = nil
        setup.harness = harness.id
        setup.model = model
        fitMode()
    }

    func choose(mode: String) {
        setup.mode = mode
    }

    /// Lets go of a mode the harness doesn't have.
    private func fitMode() {
        if !modes.contains(where: { $0.id == setup.mode }) {
            setup.mode = nil
        }
    }

    /// "Claude Code · Sonnet 5.5".
    func detail(_ agent: AgentOption) -> String {
        let harness = options?.harnesses.first { $0.id == agent.harness }?.name ?? Format.harness(agent.harness)
        return agent.model.isEmpty ? harness : "\(harness) · \(agent.model)"
    }
}
