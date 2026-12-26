import GirardKit
import SwiftUI

/// The pill under a ticket's text: the agent, or the custom model.
struct AgentPill: View {
    let setup: TicketSetupModel
    let open: () -> Void

    var body: some View {
        Button(action: open) {
            HStack(spacing: 6) {
                Image(systemName: setup.agent == nil ? "cpu" : "bolt").font(.footnote)
                Text(setup.name).font(.subheadline.weight(.medium)).lineLimit(1)
                Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
            }
            .foregroundStyle(Theme.foreground)
            .padding(.horizontal, 12)
            .frame(minHeight: 36)
            .background(Theme.secondary, in: Capsule())
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("Who works on it: \(setup.name)")
        .accessibilityAddTraits(.isButton)
    }
}

/// "Who works on it": the agents, a custom harness and model, and the
/// mode for after the plan.
struct AgentPickerSheet: View {
    private enum Page: Hashable {
        case harnesses
        case models(harness: String)
        case modes
    }

    let setup: TicketSetupModel
    @State private var path: [Page] = []
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack(path: $path) {
            List {
                if let agents = setup.options?.agents, !agents.isEmpty {
                    Section("Agents") {
                        ForEach(agents) { agent in
                            ChoiceRow(
                                title: agent.name, detail: setup.detail(agent), selected: setup.setup.agent == agent.id
                            ) {
                                setup.choose(agent: agent)
                            }
                        }
                    }
                }
                Section {
                    NavigationLink(value: Page.harnesses) {
                        HStack {
                            VStack(alignment: .leading, spacing: 1) {
                                Text("Custom").foregroundStyle(Theme.foreground)
                                Text(custom).font(.footnote).foregroundStyle(Theme.muted)
                            }
                            Spacer(minLength: 8)
                            if setup.agent == nil, setup.model != nil {
                                Checkmark()
                            }
                        }
                        .frame(minHeight: 44)
                    }
                }
                if !setup.modes.isEmpty {
                    Section("After the plan is approved") {
                        NavigationLink(value: Page.modes) {
                            LabeledContent("Works in", value: setup.modeName).frame(minHeight: 32)
                        }
                    }
                }
            }
            .modifier(PickerList(title: "Who works on it", done: { dismiss() }))
            .navigationDestination(for: Page.self) { page in
                switch page {
                case .harnesses: harnesses
                case .models(let id): models(id)
                case .modes: modes
                }
            }
        }
        .presentationDetents([.fraction(0.75), .large])
        .presentationDragIndicator(.visible)
        .presentationBackground(Theme.background)
        .privacyCovered()
    }

    private var custom: String {
        guard let model = setup.model, let harness = setup.harness else { return "Pick a harness and model" }
        return "\(harness.name) · \(model.name)"
    }

    private var harnesses: some View {
        List(setup.options?.harnesses ?? []) { harness in
            NavigationLink(value: Page.models(harness: harness.id)) {
                HStack {
                    Text(harness.name).foregroundStyle(Theme.foreground)
                    Spacer(minLength: 8)
                    if setup.agent == nil, setup.setup.harness == harness.id {
                        Checkmark()
                    }
                }
                .frame(minHeight: 32)
            }
        }
        .modifier(PickerList(title: "Harness", done: { dismiss() }))
    }

    private func models(_ id: String) -> some View {
        let harness = setup.options?.harnesses.first { $0.id == id }
        return List {
            if let harness {
                ForEach(providers(harness.models), id: \.self) { provider in
                    Section(provider) {
                        ForEach(harness.models.filter { $0.providerName == provider }, id: \.self) { model in
                            ChoiceRow(
                                title: model.name, detail: nil,
                                selected: setup.harness?.id == id && setup.model == model
                            ) {
                                setup.choose(model: model.ref, harness: harness)
                                path = []
                            }
                        }
                    }
                }
            }
        }
        .overlay {
            if harness?.models.isEmpty != false {
                ContentUnavailableView("No models", systemImage: "cpu")
            }
        }
        .modifier(PickerList(title: harness?.name ?? "Model", done: { dismiss() }))
    }

    private var modes: some View {
        List(setup.modes, id: \.self) { mode in
            ChoiceRow(
                title: mode.label, detail: mode.description.isEmpty ? nil : mode.description,
                selected: setup.setup.mode == mode.id
            ) {
                setup.choose(mode: mode.id)
                path = []
            }
        }
        .modifier(PickerList(title: "Works in", done: { dismiss() }))
    }

    /// The providers' names, in the computer's order.
    private func providers(_ models: [ModelOption]) -> [String] {
        models.reduce(into: []) { names, model in
            if !names.contains(model.providerName) {
                names.append(model.providerName)
            }
        }
    }
}

private struct PickerList: ViewModifier {
    let title: String
    let done: () -> Void

    func body(content: Content) -> some View {
        content
            .listStyle(.insetGrouped)
            .scrollContentBackground(.hidden)
            .background(Theme.background)
            .navigationTitle(title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done", action: done).fontWeight(.semibold)
                }
            }
    }
}

private struct Checkmark: View {
    var body: some View {
        Image(systemName: "checkmark")
            .font(.subheadline.weight(.semibold))
            .foregroundStyle(Theme.accentText)
            .accessibilityLabel("Selected")
    }
}

private struct ChoiceRow: View {
    let title: String
    let detail: String?
    let selected: Bool
    let choose: () -> Void

    var body: some View {
        Button(action: choose) {
            HStack {
                VStack(alignment: .leading, spacing: 1) {
                    Text(title)
                        .fontWeight(selected ? .semibold : .regular)
                        .foregroundStyle(Theme.foreground)
                    if let detail {
                        Text(detail).font(.footnote).foregroundStyle(Theme.muted)
                    }
                }
                Spacer(minLength: 8)
                if selected {
                    Checkmark()
                }
            }
            .frame(minHeight: 44)
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .combine)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : [.isButton])
    }
}
