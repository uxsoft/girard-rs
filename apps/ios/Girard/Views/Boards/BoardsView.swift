import GirardKit
import SwiftUI

/// A project's board on a computer.
struct BoardRef: Hashable {
    var hostId: HostId
    var projectId: String

    /// How Settings remembers it.
    var key: String { "\(hostId.rawValue)/\(projectId)" }
}

/// A board the switcher offers.
struct BoardChoice: Hashable {
    var ref: BoardRef
    var name: String
}

/// The Kanban board of one project: a column at a time, swiped or picked
/// from the chips.
struct BoardsView: View {
    @Environment(AppModel.self) private var app
    @State private var path = NavigationPath()
    @State private var model: BoardModel?
    @State private var creating = false
    @State private var showingAutopilot = false
    /// Why a new ticket stayed in Backlog.
    @State private var notice: String?
    /// The board picked for the user until they pick one, kept while it's
    /// listed so it doesn't follow whichever computer connects first.
    @State private var fallback: BoardRef?

    var body: some View {
        NavigationStack(path: $path) {
            VStack(alignment: .leading, spacing: 0) {
                header
                if let model, model.host.id == current?.hostId, model.projectId == current?.projectId {
                    BoardColumns(model: model, open: { path.append($0) }, openTicket: { path.append($0) })
                } else {
                    empty
                }
            }
            .background(Theme.background)
            .toolbar(.hidden, for: .navigationBar)
            .navigationDestination(for: SessionRef.self) { ref in
                SessionDestination(ref: ref)
            }
            .navigationDestination(for: TicketRef.self) { ref in
                TicketDestination(ref: ref)
            }
        }
        .sheet(isPresented: $creating) {
            if let model {
                TicketEditorSheet(
                    kind: .create, draft: TicketDraft(column: model.selected),
                    projectName: model.host.project(model.projectId)?.name,
                    setup: TicketSetupModel(host: model.host, projectId: model.projectId),
                    note: { model.addingNote($0) }
                ) { draft in
                    switch await model.create(draft) {
                    case .created(_, let why):
                        notice = why
                        return nil
                    case .failed(let message):
                        return message
                    }
                }
            }
        }
        .sheet(isPresented: $showingAutopilot) {
            if let model {
                AutopilotSheet(model: model) { ticket in
                    showingAutopilot = false
                    if let session = model.session(for: ticket) {
                        path.append(SessionRef(hostId: model.host.id, sessionId: session.id))
                    } else {
                        path.append(TicketRef(hostId: model.host.id, ticketId: ticket.id))
                    }
                }
            }
        }
        .alert("Added to Backlog", isPresented: Binding(get: { notice != nil }, set: { if !$0 { notice = nil } })) {
            Button("OK", role: .cancel) {}
        } message: {
            Text(notice ?? "")
        }
        .onChange(of: current, initial: true) { _, current in
            if app.settings.boardProject == nil {
                fallback = current
            }
        }
        .task(id: current) {
            // Back on the tab, the same board reopens with its column.
            if let model, model.host.id == current?.hostId, model.projectId == current?.projectId {
                await model.open()
                return
            }
            model?.close()
            guard let current, let host = app.hub.host(current.hostId) else {
                model = nil
                return
            }
            let board = BoardModel(host: host, projectId: current.projectId)
            model = board
            await board.open()
        }
        .onDisappear { model?.close() }
    }

    /// Every project on every computer, as the switcher lists them.
    private var boards: [BoardChoice] {
        app.hub.hosts.flatMap { host in
            host.projects.map { project in
                BoardChoice(
                    ref: BoardRef(hostId: host.id, projectId: project.id),
                    name: app.hub.showsHostNames ? "\(project.name) · \(host.name)" : project.name)
            }
        }
    }

    /// The one last picked, else the one picked for the user, else the
    /// first on a connected computer.
    private var current: BoardRef? {
        let all = boards.map(\.ref)
        if let saved = app.settings.boardProject, let ref = all.first(where: { $0.key == saved }) {
            return ref
        }
        if let fallback, all.contains(fallback) {
            return fallback
        }
        let connected = Set(app.hub.hosts.filter(\.status.isConnected).map(\.id))
        return all.first { connected.contains($0.hostId) } ?? all.first
    }

    private var header: some View {
        HStack(alignment: .center, spacing: 8) {
            let boards = self.boards
            if let current, let name = app.hub.host(current.hostId)?.project(current.projectId)?.name {
                if boards.count > 1 {
                    Menu {
                        Picker("Project", selection: pick) {
                            ForEach(boards, id: \.ref) { board in
                                Text(board.name).tag(board.ref)
                            }
                        }
                    } label: {
                        HStack(spacing: 6) {
                            title(name)
                            Image(systemName: "chevron.down")
                                .font(.subheadline.weight(.semibold))
                                .foregroundStyle(Theme.muted)
                        }
                    }
                    .accessibilityLabel("Board: \(name)")
                } else {
                    title(name)
                }
            } else {
                title("Board")
            }
            Spacer(minLength: 0)
            if let model, model.host.id == current?.hostId, model.projectId == current?.projectId,
                let autopilot = model.autopilot
            {
                AutopilotPill(board: autopilot) { showingAutopilot = true }
                    .layoutPriority(1)
            }
            if let model, model.host.canWrite, model.host.id == current?.hostId, model.projectId == current?.projectId {
                Button {
                    creating = true
                } label: {
                    Image(systemName: "plus")
                        .font(.system(size: 17, weight: .semibold))
                        .foregroundStyle(Theme.onAccent)
                        .frame(width: 32, height: 32)
                        .background(Theme.accent, in: Circle())
                        .frame(width: 44, height: 44)
                }
                .disabled(!model.host.status.isConnected)
                .accessibilityLabel("New ticket")
            }
        }
        .padding(.horizontal, 20)
        .padding(.top, 16)
        .padding(.bottom, 6)
    }

    private func title(_ text: String) -> some View {
        Text(text)
            .font(.largeTitle.weight(.bold))
            .foregroundStyle(Theme.foreground)
            .lineLimit(1)
            .minimumScaleFactor(0.6)
            .accessibilityAddTraits(.isHeader)
    }

    private var pick: Binding<BoardRef> {
        Binding(
            get: { current ?? BoardRef(hostId: HostId(""), projectId: "") },
            set: { app.settings.boardProject = $0.key })
    }

    @ViewBuilder private var empty: some View {
        VStack(spacing: 10) {
            OfflineBanners()
            if current != nil {
                // The board for it is on its way.
                ProgressView().frame(maxHeight: .infinity)
            } else if app.hub.hosts.contains(where: \.loaded) {
                ContentUnavailableView(
                    "No projects", systemImage: "rectangle.split.3x1",
                    description: Text("Add a project in Girard on your computer to see its board here."))
            } else {
                ContentUnavailableView(
                    "Not connected", systemImage: "wifi.slash",
                    description: Text("The board shows once a computer is reachable."))
            }
        }
        .padding(.horizontal, 16)
        .frame(maxWidth: .infinity, maxHeight: .infinity)
    }
}

/// The chips and the columns under them, with the move sheet.
struct BoardColumns: View {
    @Bindable var model: BoardModel
    let open: (SessionRef) -> Void
    let openTicket: (TicketRef) -> Void
    @State private var moving: TicketSummary?
    @State private var failure: String?

    var body: some View {
        VStack(spacing: 0) {
            StageChips(model: model)
            if let error = model.loadError, !model.loaded {
                VStack(spacing: 10) {
                    OfflineBanners()
                    ContentUnavailableView(
                        "Couldn't load the board", systemImage: "exclamationmark.triangle",
                        description: Text(error))
                }
                .padding(.horizontal, 16)
                .frame(maxHeight: .infinity)
            } else {
                TabView(selection: $model.selected) {
                    ForEach(BoardModel.stages, id: \.self) { stage in
                        column(stage).tag(stage)
                    }
                }
                .tabViewStyle(.page(indexDisplayMode: .never))
            }
        }
        .confirmationDialog(
            Text("Move “\(moving?.title ?? "")” to"), isPresented: present($moving), titleVisibility: .visible,
            presenting: moving
        ) { ticket in
            ForEach(model.moves(for: ticket)) { option in
                Button(option.label, role: option.destructive ? .destructive : nil) {
                    move(ticket, to: option.stage)
                }
            }
        } message: { ticket in
            // The sheet is the confirmation: a second alert presented while
            // it dismisses can be dropped, so the warning goes here.
            if model.moves(for: ticket).contains(where: \.destructive) {
                Text("Red moves skip code review.")
            }
        }
        .alert("Couldn't move", isPresented: present($failure), presenting: failure) { _ in
            Button("OK", role: .cancel) {}
        } message: { message in
            Text(message)
        }
    }

    private func column(_ stage: Stage) -> some View {
        ScrollView {
            LazyVStack(spacing: 10) {
                if stage == model.selected {
                    OfflineBanners()
                }
                let tickets = model.tickets(in: stage)
                if tickets.isEmpty && model.loaded {
                    Text("No tickets in \(BoardModel.label(stage))")
                        .font(.subheadline)
                        .foregroundStyle(Theme.muted)
                        .padding(.top, 40)
                }
                ForEach(tickets, id: \.id) { ticket in
                    TicketCard(
                        ticket: ticket, badge: model.badge(for: ticket), session: model.session(for: ticket),
                        canMove: !model.moves(for: ticket).isEmpty, isMoving: model.moving.contains(ticket.id),
                        queue: model.queueLabel(for: ticket),
                        open: opener(ticket),
                        move: { moving = ticket })
                }
            }
            .padding(.horizontal, 16)
            .padding(.top, 8)
            .padding(.bottom, 24)
        }
        .refreshable { await model.refresh() }
    }

    /// Opens the ticket's session, or its details before it has one.
    private func opener(_ ticket: TicketSummary) -> (() -> Void)? {
        guard let session = model.session(for: ticket) else {
            let ref = TicketRef(hostId: model.host.id, ticketId: ticket.id)
            return { openTicket(ref) }
        }
        let ref = SessionRef(hostId: model.host.id, sessionId: session.id)
        return { open(ref) }
    }

    private func move(_ ticket: TicketSummary, to stage: Stage) {
        Task {
            if let message = await model.move(ticket, to: stage) {
                failure = message
            }
        }
    }

    private func present<T>(_ value: Binding<T?>) -> Binding<Bool> {
        Binding(get: { value.wrappedValue != nil }, set: { if !$0 { value.wrappedValue = nil } })
    }
}

/// The column chips, each with its count.
struct StageChips: View {
    @Bindable var model: BoardModel

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 6) {
                    ForEach(BoardModel.stages, id: \.self) { stage in
                        chip(stage).id(stage)
                    }
                }
                .padding(.horizontal, 20)
                .padding(.vertical, 4)
            }
            .onChange(of: model.selected, initial: true) { _, stage in
                withAnimation { proxy.scrollTo(stage, anchor: .center) }
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Columns")
    }

    private func chip(_ stage: Stage) -> some View {
        let selected = stage == model.selected
        let count = model.count(in: stage)
        return Button {
            withAnimation { model.selected = stage }
        } label: {
            HStack(spacing: 6) {
                Text(BoardModel.label(stage))
                Text("\(count)").fontWeight(.medium).opacity(0.7)
            }
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(selected ? Theme.background : Theme.foreground)
            .padding(.horizontal, 12)
            .frame(height: 34)
            .background(selected ? Theme.foreground : Theme.card, in: Capsule())
        }
        .buttonStyle(.plain)
        .accessibilityLabel("\(BoardModel.label(stage)), \(count) \(count == 1 ? "ticket" : "tickets")")
        .accessibilityAddTraits(selected ? [.isSelected] : [])
    }
}
