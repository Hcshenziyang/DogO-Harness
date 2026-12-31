import SwiftUI

/// 设置页共用的页签条。整块点击，选中项用底色标识，不给每项单独描边。
struct SettingsTabs<Tab: Hashable & RawRepresentable>: View where Tab.RawValue == String {
    let items: [Tab]
    @Binding var selection: Tab
    var icon: (Tab) -> String? = { _ in nil }
    var busy: Bool

    var body: some View {
        HStack(spacing: 10) {
            HStack(spacing: 2) {
                ForEach(items, id: \.self) { item in
                    let active = item == selection
                    Button { selection = item } label: {
                        HStack(spacing: 6) {
                            if let symbol = icon(item) {
                                Image(systemName: symbol).accessibilityHidden(true)
                            }
                            Text(item.rawValue).lineLimit(1)
                        }
                        .font(.callout.weight(.medium))
                        .foregroundStyle(active ? Color.clay : Color.inkSecondary)
                        .padding(.horizontal, 12)
                        .frame(height: 28)
                        .background(active ? Color.surface : Color.clear, in: RoundedRectangle(cornerRadius: 7))
                        .motion(.page, value: active)
                    }
                    .buttonStyle(PickerRowStyle())
                    .accessibilityAddTraits(active ? [.isSelected] : [])
                }
            }
            .padding(3)
            .background(Color.rail, in: RoundedRectangle(cornerRadius: 10))
            Spacer(minLength: 0)
            if busy { ProgressView().controlSize(.small) }
        }
    }
}

/// 短列表直接选；长列表可按名称过滤，打开时定位到当前项。
struct SettingsChoice<Item: Identifiable>: View {
    let title: String
    let icon: String
    let value: String
    let items: [Item]
    let selected: Item.ID?
    let name: (Item) -> String
    let choose: (Item) -> Void
    @LocalState private var open = false
    @LocalState private var query = ""
    @LocalState private var highlighted: Item.ID?
    private enum Focus { case search, list }
    @FocusState private var focused: Focus?

    private var searchable: Bool { items.count > 7 || !query.isEmpty }

    private var matches: [Item] {
        let text = query.trimmingCharacters(in: .whitespacesAndNewlines)
        return text.isEmpty ? items : items.filter { name($0).localizedStandardContains(text) }
    }

    var body: some View {
        Button {
            query = ""
            highlighted = selected ?? items.first?.id
            open.toggle()
        } label: {
            HStack(spacing: 7) {
                Image(systemName: icon).foregroundStyle(Color.inkSecondary)
                Text(value).lineLimit(1).truncationMode(.middle)
                MenuChevron()
            }
        }
        .buttonStyle(ComposerControlStyle(open: open))
        .background(Color.mist, in: RoundedRectangle(cornerRadius: 8))
        .disabled(items.isEmpty)
        .help(value)
        .accessibilityLabel(title)
        .accessibilityValue(value)
        .popover(isPresented: $open) { options }
    }

    private func pick(_ item: Item) {
        open = false
        if item.id != selected { choose(item) }
    }

    private var options: some View {
        let results = matches
        return VStack(spacing: 4) {
            if searchable {
                HStack {
                    Image(systemName: "magnifyingglass").foregroundStyle(Color.inkSecondary)
                    TextField("搜索" + title, text: $query)
                        .textFieldStyle(.plain)
                        .focused($focused, equals: .search)
                        .onSubmit { pickHighlighted() }
                    if !query.isEmpty {
                        Button("清空", systemImage: "xmark.circle.fill") { query = "" }
                            .labelStyle(.iconOnly).buttonStyle(.plain)
                    }
                }
                .padding(8)
                Divider()
            }
            if results.isEmpty {
                Text("无匹配项").foregroundStyle(Color.inkSecondary).padding(12)
            } else {
                ScrollViewReader { reader in
                    ScrollView {
                        VStack(spacing: 0) {
                            ForEach(results) { item in
                                let current = item.id == selected
                                Button { pick(item) } label: {
                                    HStack {
                                        Text(name(item)).lineLimit(1).truncationMode(.middle)
                                        Spacer(minLength: 6)
                                        if current { Image(systemName: "checkmark").foregroundStyle(Color.clay) }
                                    }
                                    .padding(.horizontal, 10)
                                    .frame(height: 32)
                                }
                                .buttonStyle(PickerRowStyle())
                                .background(highlighted == item.id ? Color.claySoft : Color.clear,
                                            in: RoundedRectangle(cornerRadius: 7))
                                .help(name(item))
                                .accessibilityAddTraits(current ? [.isSelected] : [])
                                .id(item.id)
                            }
                        }
                    }
                    .frame(height: CGFloat(min(results.count, 8)) * 32)
                    .onAppear { if let highlighted { reader.scrollTo(highlighted, anchor: .center) } }
                    .onChange(of: highlighted) { _, id in
                        if let id { reader.scrollTo(id) }
                    }
                }
            }
        }
        .padding(6)
        .frame(width: 312)
        .focusable(!searchable)
        .focusEffectDisabled()
        .focused($focused, equals: .list)
        .onAppear { focused = searchable ? .search : .list }
        .onChange(of: query) { _, _ in highlighted = results.first?.id }
        .onKeyPress(keys: [.upArrow, .downArrow]) { key in
            guard !results.isEmpty, (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() != true else { return .ignored }
            let index = results.firstIndex { $0.id == highlighted } ?? 0
            let next = index + (key.key == .upArrow ? -1 : 1)
            highlighted = results[min(max(0, next), results.count - 1)].id
            return .handled
        }
        .onKeyPress(.return) {
            guard !searchable else { return .ignored }
            pickHighlighted()
            return .handled
        }
        .onExitCommand { open = false }
    }

    private func pickHighlighted() {
        if let item = matches.first(where: { $0.id == highlighted }) { pick(item) }
    }
}

struct SettingsLink: View {
    let title: String
    let icon: String
    var detail: String? = nil
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 10) {
                Image(systemName: icon).foregroundStyle(Color.clay).frame(width: 20)
                Text(title).fontWeight(.medium)
                Spacer()
                if let detail { Text(detail).font(.caption).foregroundStyle(Color.inkSecondary) }
                Image(systemName: "chevron.right").font(.caption).foregroundStyle(Color.inkSecondary)
            }
            .padding(10)
        }
        .buttonStyle(PickerRowStyle())
    }
}
