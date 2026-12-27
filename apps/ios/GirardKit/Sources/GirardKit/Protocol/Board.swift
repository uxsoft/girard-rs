import Foundation

// A board's autopilot, and who works on its tickets. Since 1.7.

/// A board's autopilot.
public struct Board: Codable, Sendable, Equatable {
    public var autopilot: Bool
    /// The ticket it works on.
    public var current: AutopilotTicket?
    /// The To Do tickets it starts next, in order.
    public var queue: [String]
    /// Why it switched itself off.
    public var paused: String?

    public init(
        autopilot: Bool = false, current: AutopilotTicket? = nil, queue: [String] = [], paused: String? = nil
    ) {
        self.autopilot = autopilot
        self.current = current
        self.queue = queue
        self.paused = paused
    }

    enum CodingKeys: String, CodingKey {
        case autopilot, current, queue, paused
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        autopilot = try c.decode(Bool.self, forKey: .autopilot)
        current = try c.decodeIfPresent(AutopilotTicket.self, forKey: .current)
        queue = try c.decode([String].self, forKey: .queue, default: [])
        paused = try c.decodeIfPresent(String.self, forKey: .paused)
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(autopilot, forKey: .autopilot)
        try c.encodeIfPresent(current, forKey: .current)
        if !queue.isEmpty { try c.encode(queue, forKey: .queue) }
        try c.encodeIfPresent(paused, forKey: .paused)
    }
}

/// The steps autopilot takes a ticket through, in order.
public enum AutopilotStep: String, Codable, Sendable, Equatable {
    case plan, implement, review, fix, merge, unknown

    /// The ones this version knows, in order.
    public static let all: [AutopilotStep] = [.plan, .implement, .review, .fix, .merge]

    public init(from decoder: Decoder) throws {
        self = Self(rawValue: try decoder.singleValueContainer().decode(String.self)) ?? .unknown
    }
}

public struct StepReached: Codable, Sendable, Equatable {
    public var step: AutopilotStep
    /// Unix milliseconds.
    public var at: Int64

    public init(step: AutopilotStep, at: Int64) {
        self.step = step
        self.at = at
    }
}

public struct AutopilotTicket: Codable, Sendable, Equatable {
    public var ticketId: String
    public var title: String
    public var step: AutopilotStep
    /// It needs the user before it goes on.
    public var waiting: Bool
    /// When it reached each step so far, in order.
    public var reached: [StepReached]

    public init(
        ticketId: String, title: String, step: AutopilotStep, waiting: Bool = false, reached: [StepReached] = []
    ) {
        self.ticketId = ticketId
        self.title = title
        self.step = step
        self.waiting = waiting
        self.reached = reached
    }

    enum CodingKeys: String, CodingKey {
        case ticketId = "ticket_id"
        case title, step, waiting, reached
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        ticketId = try c.decode(String.self, forKey: .ticketId)
        title = try c.decode(String.self, forKey: .title)
        step = try c.decode(AutopilotStep.self, forKey: .step)
        waiting = try c.decode(Bool.self, forKey: .waiting, default: false)
        reached = try c.decode([StepReached].self, forKey: .reached, default: [])
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(ticketId, forKey: .ticketId)
        try c.encode(title, forKey: .title)
        try c.encode(step, forKey: .step)
        try c.encode(waiting, forKey: .waiting)
        if !reached.isEmpty { try c.encode(reached, forKey: .reached) }
    }
}

/// Who works on a ticket: an agent, or a harness and model.
public struct TicketSetup: Codable, Sendable, Equatable {
    /// An ``AgentOption/id``. It sets the harness and model, so those are
    /// ignored with it.
    public var agent: String?
    /// A ``HarnessOption/id``.
    public var harness: String?
    public var model: ModelRef?
    /// The mode it works in once its plan is approved.
    public var mode: String?

    public init(agent: String? = nil, harness: String? = nil, model: ModelRef? = nil, mode: String? = nil) {
        self.agent = agent
        self.harness = harness
        self.model = model
        self.mode = mode
    }
}

/// The answer to `ticket.options`.
public struct TicketOptions: Codable, Sendable, Equatable {
    public var agents: [AgentOption]
    public var harnesses: [HarnessOption]
    /// The ticket's setup, or what a new ticket gets.
    public var setup: TicketSetup

    public init(agents: [AgentOption], harnesses: [HarnessOption], setup: TicketSetup) {
        self.agents = agents
        self.harnesses = harnesses
        self.setup = setup
    }
}

public struct AgentOption: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    /// The ``HarnessOption/id`` it runs on, whose modes it takes.
    public var harness: String
    /// Its model's name.
    public var model: String

    public init(id: String, name: String, harness: String, model: String) {
        self.id = id
        self.name = name
        self.harness = harness
        self.model = model
    }
}

public struct HarnessOption: Codable, Sendable, Equatable, Identifiable {
    public var id: String
    public var name: String
    public var models: [ModelOption]
    /// The modes a ticket can work in.
    public var modes: [ModeOption]

    public init(id: String, name: String, models: [ModelOption], modes: [ModeOption]) {
        self.id = id
        self.name = name
        self.models = models
        self.modes = modes
    }
}
