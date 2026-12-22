import UIKit

final class CompanionsViewController: UIViewController, UICollectionViewDelegate {
    enum Section: Int, CaseIterable {
        case notes, agents, sideChats, terminals

        var title: String {
            switch self {
            case .notes: "Team notes"
            case .agents: "Agents"
            case .sideChats: "Side chats"
            case .terminals: "Terminals"
            }
        }
    }

    enum Action: Hashable {
        case newSideChat, fork, forkSession, newTerminal
    }

    private enum Item: Hashable {
        case header(Section)
        case teamNotes
        case agent(String)
        case delegated(String)
        case sideChat(String)
        case terminal(ObjectIdentifier)
        case action(Action)
        case empty(Section)
    }

    private let app: AppModel
    let chatId: String
    private weak var source: SessionSource?
    var open: ((UIViewController) -> Void)?
    var openSideChat: ((String) -> Void)?
    var openForkedSession: ((String) -> Void)?
    var initialSection: Section?
    var close: (() -> Void)?
    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!
    private var agents: [String: SubagentRow] = [:]
    private var delegated: [String: SubagentRow] = [:]
    private var askers: [String: Asker] = [:]
    private var held: [String: (requestId: String, at: Date)] = [:]
    private var sides: [String: SessionRowVM] = [:]
    private var terminals: [ObjectIdentifier: TerminalTab] = [:]
    private var tokens: [AnyObject] = []
    private var ticker: Timer?
    private var forking = false
    private let inSheet: Bool

    init(app: AppModel, chatId: String, inSheet: Bool, source: SessionSource? = nil) {
        self.app = app
        self.chatId = chatId
        self.inSheet = inSheet
        self.source = source
        super.init(nibName: nil, bundle: nil)
    }

    private var activeSource: SessionSource? {
        source ?? SessionViewController.live(chatId)?.sessionSource
    }

    private var isRemovedSession: Bool {
        activeSource?.shareRemovalReason != nil
    }

    private var isArchivedGuestSession: Bool {
        if let activeSource {
            return activeSource.isArchived && activeSource.shareRole != .owner
        }
        if let shared = app.sharedChat(chatId) {
            return shared.archived && shared.role != .owner
        }
        return false
    }

    private var isReadOnlySession: Bool {
        if let activeSource {
            let ownerDrivenGuest = activeSource.shareRole != .owner
                && MultiplayerFormat.normalizedOwnerDrivenReason(activeSource.ownerDrivenReason) != nil
            return activeSource.isReadOnly
                || activeSource.isFrozen
                || activeSource.shareRemovalReason != nil
                || (activeSource.isArchived && activeSource.shareRole != .owner)
                || ownerDrivenGuest
        }
        if let shared = app.sharedChat(chatId) {
            let ownerDrivenGuest = shared.role != .owner
                && MultiplayerFormat.normalizedOwnerDrivenReason(shared.ownerDrivenReason) != nil
            return shared.readOnly
                || shared.frozen
                || (shared.archived && shared.role != .owner)
                || ownerDrivenGuest
        }
        return false
    }

    private var isSharedOnlySession: Bool {
        app.sharedChat(chatId) != nil && app.row(chatId) == nil
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = inSheet ? .clear : Palette.background
        navigationItem.title = app.row(chatId)?.title ?? app.sharedChat(chatId)?.title ?? "Session"
        navigationItem.subtitle = "Team notes, agents, side chats & terminals"
        navigationItem.largeTitleDisplayMode = .never
        if inSheet {
            navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
                self?.dismiss(animated: true)
            })
        } else {
            syncClose()
        }
        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.backgroundColor = .clear
        config.showsSeparators = false
        config.trailingSwipeActionsConfigurationProvider = { [weak self] path in self?.trailingSwipe(path) }
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "companions"
        view.addSubview(collectionView)

        let header = UICollectionView.CellRegistration<CompanionHeaderCell, Section> { [weak self] cell, _, section in
            cell.configure(title: section.title, button: self?.headerButton(section))
        }
        let notesCell = UICollectionView.CellRegistration<CompanionCell, Item> { [weak self] cell, _, _ in
            guard let self else { return }
            let count = self.activeSource?.comments.filter { $0.deletedAt == nil }.count ?? 0
            let state = self.activeSource?.commentsState ?? .ready
            cell.configure(teamNotesCount: count, state: state)
        }
        let agent = UICollectionView.CellRegistration<CompanionCell, String> { [weak self] cell, _, id in
            guard let row = self?.agents[id] else { return }
            cell.configure(agent: row)
        }
        let delegatedCell = UICollectionView.CellRegistration<DelegatedAgentCell, String> { [weak self] cell, _, id in
            guard let self, let row = self.delegated[id] else { return }
            let ask = self.askers[id]?.ask
            cell.configure(row, ask: ask, held: ask != nil && self.held[id]?.requestId == ask?.requestId)
            cell.onAnswer = { [weak self] answer in self?.answer(id, answer) }
            cell.onStop = { [weak self] in self?.stopDelegated(id) }
        }
        let side = UICollectionView.CellRegistration<SessionCell, String> { [weak self] cell, _, id in
            guard let vm = self?.sides[id] else { return }
            cell.configure(vm)
            cell.accessibilityIdentifier = "companion-side-chat"
        }
        let terminal = UICollectionView.CellRegistration<CompanionCell, ObjectIdentifier> { [weak self] cell, _, id in
            guard let self, let tab = self.terminals[id] else { return }
            cell.configure(terminal: tab, host: self.app.deviceName(tab.ref.deviceId))
        }
        let action = UICollectionView.CellRegistration<CompanionCell, Action> { [weak self] cell, _, action in
            cell.configure(action: action, busy: action == .fork && self?.forking == true)
        }
        let empty = UICollectionView.CellRegistration<UICollectionViewListCell, Section> { cell, _, section in
            var c = UIListContentConfiguration.cell()
            c.text = switch section {
            case .notes: "Human-only discussion · Not visible to the coding agent."
            case .agents: "No subagents yet"
            case .sideChats: "Ask something on the side without derailing the main thread."
            case .terminals: "A shell on this session's computer, in its folder."
            }
            c.textProperties.font = Fonts.ui(.sans, 14)
            c.textProperties.color = Palette.tertiary
            c.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 2, leading: 20, bottom: 8, trailing: 20)
            cell.contentConfiguration = c
            var bg = UIBackgroundConfiguration.clear()
            bg.backgroundColor = .clear
            cell.backgroundConfiguration = bg
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            switch item {
            case let .header(s): cv.dequeueConfiguredReusableCell(using: header, for: path, item: s)
            case .teamNotes: cv.dequeueConfiguredReusableCell(using: notesCell, for: path, item: item)
            case let .agent(id): cv.dequeueConfiguredReusableCell(using: agent, for: path, item: id)
            case let .delegated(id): cv.dequeueConfiguredReusableCell(using: delegatedCell, for: path, item: id)
            case let .sideChat(id): cv.dequeueConfiguredReusableCell(using: side, for: path, item: id)
            case let .terminal(id): cv.dequeueConfiguredReusableCell(using: terminal, for: path, item: id)
            case let .action(a): cv.dequeueConfiguredReusableCell(using: action, for: path, item: a)
            case let .empty(s): cv.dequeueConfiguredReusableCell(using: empty, for: path, item: s)
            }
        }
        tokens.append(app.observeSession(chatId) { [weak self] in self?.scheduleReload() })
        tokens.append(app.observe { [weak self] in self?.scheduleReload() })
        tokens.append(app.terminals.observe { [weak self] chat in
            guard let self, chat == self.chatId else { return }
            self.scheduleReload()
        })
        reload(animated: false)
    }

    var showsClose = false { didSet { if showsClose != oldValue, isViewLoaded { syncClose() } } }

    private func syncClose() {
        guard !inSheet else { return }
        navigationItem.rightBarButtonItem = showsClose ? UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
            self?.close?()
        }) : nil
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        app.client?.warmDirect(chatId: chatId)
        ticker?.invalidate()
        ticker = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in self?.tick() }
        if let section = initialSection {
            initialSection = nil
            if let path = dataSource.indexPath(for: .header(section)) {
                collectionView.scrollToItem(at: path, at: .top, animated: true)
            }
        }
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        ticker?.invalidate()
    }

    private func tick() {
        var s = dataSource.snapshot()
        let live = agents.values.filter { $0.state == .running }.map { Item.agent($0.id) }
            + delegated.filter { $0.value.state == .running }.map { Item.delegated($0.key) }
        guard !live.isEmpty else { return }
        s.reconfigureItems(live.filter { s.indexOfItem($0) != nil })
        dataSource.apply(s, animatingDifferences: false)
    }

    private func headerButton(_ section: Section) -> UIButton? {
        guard section != .agents, section != .notes else { return nil }
        if isReadOnlySession || isSharedOnlySession {
            if section == .sideChats {
                guard !isRemovedSession && app.orgFeatures.driving else { return nil }
                let button = UIButton(configuration: {
                    var c = UIButton.Configuration.glass()
                    c.image = UIImage(systemName: "arrow.triangle.branch", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .bold))
                    c.baseForegroundColor = Palette.text
                    c.cornerStyle = .capsule
                    c.contentInsets = NSDirectionalEdgeInsets(top: 6, leading: 6, bottom: 6, trailing: 6)
                    return c
                }())
                button.addAction(UIAction { [weak self] _ in self?.perform(.forkSession) }, for: .touchUpInside)
                button.accessibilityLabel = "Fork session"
                button.accessibilityIdentifier = "companions-fork-session"
                return button
            }
            if section == .terminals, isRemovedSession || isArchivedGuestSession || app.sharedChat(chatId)?.localTerminalOptIn != true {
                return nil
            }
        }
        let button = UIButton(configuration: {
            var c = UIButton.Configuration.glass()
            c.image = UIImage(systemName: "plus", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .bold))
            c.baseForegroundColor = Palette.text
            c.cornerStyle = .capsule
            c.contentInsets = NSDirectionalEdgeInsets(top: 6, leading: 6, bottom: 6, trailing: 6)
            return c
        }())
        if section == .sideChats {
            var actions: [UIAction] = [
                UIAction(title: "New Side Chat", image: UIImage(systemName: "bubble.left.and.text.bubble.right")) { [weak self] _ in self?.perform(.newSideChat) },
                UIAction(title: "Fork Into Side Chat", image: UIImage(systemName: "arrow.triangle.branch")) { [weak self] _ in self?.perform(.fork) },
            ]
            if app.orgFeatures.driving {
                actions.append(UIAction(title: "Fork to Workspace or Cloud…", image: UIImage(systemName: "square.on.square")) { [weak self] _ in self?.perform(.forkSession) })
            }
            button.menu = UIMenu(children: actions)
            button.showsMenuAsPrimaryAction = true
            button.accessibilityLabel = "Add side chat"
        } else {
            button.addAction(UIAction { [weak self] _ in self?.perform(.newTerminal) }, for: .touchUpInside)
            button.accessibilityLabel = "New terminal"
        }
        button.accessibilityIdentifier = "companions-add-\(section)"
        return button
    }

    private var reloadScheduled = false

    private func scheduleReload() {
        guard !reloadScheduled else { return }
        reloadScheduled = true
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { [weak self] in
            self?.reloadScheduled = false
            self?.reload()
        }
    }

    private func reload(animated: Bool = true) {
        let allAgents = app.sessionSubagents(chatId)
        let agentRows = allAgents.filter { $0.chatId == nil }
        let delegatedRows = allAgents.filter { $0.chatId != nil }
        let ordered = agentRows.enumerated().sorted { a, b in
            let (ra, rb) = (a.element.state == .running, b.element.state == .running)
            return ra != rb ? ra : a.offset > b.offset
        }.map(\.element)
        let sideRows = app.sideChats(of: chatId)
        let tabs = app.terminals.tabs(for: chatId)
        var changed: [Item] = []
        let oldAgents = agents
        agents = Dictionary(agentRows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        changed += agents.filter { oldAgents[$0.key] != $0.value }.map { .agent($0.key) }
        let oldDelegated = delegated
        delegated = Dictionary(delegatedRows.compactMap { r in r.chatId.map { ($0, r) } }, uniquingKeysWith: { a, _ in a })
        changed += syncAskers().map { .delegated($0) }
        changed += delegated.filter { oldDelegated[$0.key] != $0.value }.map { .delegated($0.key) }
        let oldSides = sides
        sides = Dictionary(sideRows.map { ($0.id, $0) }, uniquingKeysWith: { a, _ in a })
        changed += sides.filter { oldSides[$0.key] != $0.value }.map { .sideChat($0.key) }
        terminals = Dictionary(tabs.map { (ObjectIdentifier($0), $0) }, uniquingKeysWith: { a, _ in a })
        changed += tabs.map { .terminal(ObjectIdentifier($0)) }

        var s = NSDiffableDataSourceSnapshot<Section, Item>()
        s.appendSections([.notes])
        s.appendItems([.header(.notes), .teamNotes], toSection: .notes)
        if !ordered.isEmpty || !delegatedRows.isEmpty {
            s.appendSections([.agents])
            s.appendItems([.header(.agents)] + ordered.map { .agent($0.id) } + delegatedRows.compactMap { $0.chatId.map(Item.delegated) }, toSection: .agents)
        }
        s.appendSections([.sideChats])
        s.appendItems([.header(.sideChats)] + (sideRows.isEmpty ? [.empty(.sideChats)] : sideRows.map { .sideChat($0.id) }), toSection: .sideChats)
        if sideRows.isEmpty {
            if isReadOnlySession || isSharedOnlySession {
                if !isRemovedSession && app.orgFeatures.driving {
                    s.appendItems([.action(.forkSession)], toSection: .sideChats)
                }
            } else {
                var items: [Item] = [.action(.newSideChat), .action(.fork)]
                if app.orgFeatures.driving {
                    items.append(.action(.forkSession))
                }
                s.appendItems(items, toSection: .sideChats)
            }
        }
        s.appendSections([.terminals])
        let allowNewTerminal = !(isReadOnlySession || isSharedOnlySession) || (!isRemovedSession && !isArchivedGuestSession && app.sharedChat(chatId)?.localTerminalOptIn == true)
        let emptyTerminalItems: [Item] = allowNewTerminal ? [.empty(.terminals), .action(.newTerminal)] : [.empty(.terminals)]
        s.appendItems([.header(.terminals)] + (tabs.isEmpty ? emptyTerminalItems : tabs.map { .terminal(ObjectIdentifier($0)) }), toSection: .terminals)
        let existing = Set(s.itemIdentifiers)
        changed.append(.teamNotes)
        changed = Array(Set(changed))
        s.reconfigureItems(changed.filter { existing.contains($0) && dataSource.snapshot().indexOfItem($0) != nil })
        dataSource.apply(s, animatingDifferences: animated && view.window != nil)
        updateSheetTitle(agentRows: allAgents)
    }

    private func updateSheetTitle(agentRows: [SubagentRow]) {
        let asking = agentRows.filter { $0.asks && $0.state == .running }.count
        let running = agentRows.filter { $0.state == .running }.count
        let notes = activeSource?.comments.filter { $0.deletedAt == nil }.count ?? 0
        navigationItem.subtitle = asking > 0 ? "\(asking) need\(asking == 1 ? "s" : "") you"
            : running > 0 ? "\(running) agent\(running == 1 ? "" : "s") working"
            : notes > 0 ? "\(notes) team note\(notes == 1 ? "" : "s")"
            : "Team notes, agents, side chats & terminals"
    }

    private final class Asker {
        let handle: SessionHandle
        let opened: Bool
        var ask: DelegatedAsk?
        var token: AnyObject?
        init(handle: SessionHandle, opened: Bool) {
            self.handle = handle
            self.opened = opened
        }
    }

    private func syncAskers() -> [String] {
        var changed: [String] = []
        let asking = Set(delegated.filter { $0.value.asks && $0.value.state == .running }.keys)
        for id in askers.keys where !asking.contains(id) {
            release(id)
            changed.append(id)
        }
        for id in asking {
            if askers[id] == nil {
                guard let client = app.client else { continue }
                let existing = client.session(chatId: id)
                guard let handle = existing ?? (try? client.openSession(chatId: id)) else { continue }
                let asker = Asker(handle: handle, opened: existing == nil)
                asker.token = app.observeSession(id) { [weak self] in self?.scheduleReload() }
                askers[id] = asker
            }
            guard let asker = askers[id] else { continue }
            let ask = DelegatedAsk(asker.handle.composer().openInput)
            if ask != asker.ask {
                asker.ask = ask
                changed.append(id)
            }
            if let h = held[id], h.requestId != ask?.requestId { held[id] = nil }
        }
        return changed
    }

    private func release(_ id: String) {
        guard let asker = askers.removeValue(forKey: id) else { return }
        held[id] = nil
        if asker.opened, SessionViewController.live(id) == nil {
            app.client?.closeSession(chatId: id)
        }
    }

    private func answer(_ id: String, _ answer: DelegatedAgentCell.Answer) {
        if case .openChat = answer { return openSideChat?(id) ?? () }
        guard let asker = askers[id], let ask = asker.ask, held[id] == nil else { return }
        let label: String = switch answer {
        case .allow: "Yes"
        case .deny: "No"
        case let .option(o): o
        case .openChat: ""
        }
        do {
            try asker.handle.respondInput(requestId: ask.requestId, answers: [UserInputAnswer(questionId: ask.questionId, labels: [label])])
        } catch {
            NSLog("answer subagent failed: \(error)")
            return Toast.show("Couldn't answer it", in: view.window)
        }
        held[id] = (ask.requestId, Date())
        reconfigure(.delegated(id))
        DispatchQueue.main.asyncAfter(deadline: .now() + 4) { [weak self] in
            guard let self, let h = self.held[id], h.requestId == ask.requestId else { return }
            self.held[id] = nil
            self.reconfigure(.delegated(id))
        }
    }

    private func stopDelegated(_ id: String) {
        guard let client = app.client else { return }
        let handle = askers[id]?.handle ?? client.session(chatId: id) ?? (try? client.openSession(chatId: id))
        do {
            guard let handle else { throw CoreError.Closed }
            try handle.interrupt()
        } catch {
            NSLog("stop subagent failed: \(error)")
            Toast.show("Couldn't stop it", in: view.window)
        }
    }

    deinit {
        MainActor.assumeIsolated {
            for id in askers.keys { release(id) }
        }
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        switch dataSource.itemIdentifier(for: indexPath) {
        case .header, .empty, nil: false
        case let .agent(id): agents[id]?.docId != nil
        case .delegated: true
        default: true
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        guard let item = dataSource.itemIdentifier(for: indexPath) else { return }
        UISelectionFeedbackGenerator().selectionChanged()
        switch item {
        case .teamNotes:
            open?(TeamNotesViewController(app: app, chatId: chatId, source: activeSource))
        case let .agent(id):
            guard let row = agents[id], let doc = row.docId else { return }
            open?(SubagentViewController(app: app, parentId: chatId, docId: doc, title: row.title, running: row.state == .running))
        case let .delegated(id):
            openSideChat?(id)
        case let .sideChat(id):
            openSideChat?(id)
        case let .terminal(id):
            guard let tab = terminals[id] else { return }
            open?(TerminalViewController(app: app, chatId: chatId, tab: tab))
        case let .action(a):
            perform(a)
        case .header, .empty:
            break
        }
    }

    func perform(_ action: Action) {
        switch action {
        case .newSideChat:
            guard let id = app.createSideChat(parentId: chatId) else {
                return Toast.show("Couldn't start a side chat", in: view.window)
            }
            openSideChat?(id)
        case .fork:
            guard !forking else { return }
            forking = true
            reconfigure(.action(.fork))
            Task { @MainActor in
                defer {
                    forking = false
                    reconfigure(.action(.fork))
                }
                do {
                    let id = try await app.forkSideChat(sourceId: chatId)
                    UINotificationFeedbackGenerator().notificationOccurred(.success)
                    openSideChat?(id)
                } catch {
                    Toast.show(Self.forkError(error), in: view.window)
                }
            }
        case .forkSession:
            let sheet = ForkSheetViewController(app: app, sourceChatId: chatId) { [weak self] newChatId in
                self?.openForkedSession?(newChatId)
            }
            let nav = UINavigationController(rootViewController: sheet)
            if let presentation = nav.sheetPresentationController {
                presentation.detents = [.medium(), .large()]
                presentation.prefersGrabberVisible = true
            }
            present(nav, animated: true)
        case .newTerminal:
            open?(TerminalViewController(app: app, chatId: chatId, tab: nil))
        }
    }

    static func forkError(_ error: Error, ownerDrivenReason: String? = nil) -> String {
        if let tos = MultiplayerFormat.providerTosError(from: error, fallbackReason: ownerDrivenReason) {
            return tos
        }
        if case CoreError.HostUnavailable = error { return "Its computer isn't reachable right now" }
        if case CoreError.Unsupported = error { return "Its computer needs a newer Cielon to fork" }
        return "Couldn't fork this chat"
    }

    private func reconfigure(_ item: Item) {
        var s = dataSource.snapshot()
        guard s.indexOfItem(item) != nil else { return }
        s.reconfigureItems([item])
        dataSource.apply(s, animatingDifferences: false)
    }

    private func trailingSwipe(_ path: IndexPath) -> UISwipeActionsConfiguration? {
        switch dataSource.itemIdentifier(for: path) {
        case let .terminal(id):
            guard let tab = terminals[id] else { return nil }
            let close = UIContextualAction(style: .destructive, title: "Close") { [weak self] _, _, done in
                self?.app.terminals.close(tab)
                done(true)
            }
            close.image = UIImage(systemName: "xmark")
            return UISwipeActionsConfiguration(actions: [close])
        case let .sideChat(id):
            let archive = UIContextualAction(style: .normal, title: "Archive") { [weak self] _, _, done in
                self?.app.archive(id)
                done(true)
            }
            archive.image = UIImage(systemName: "archivebox")
            archive.backgroundColor = Palette.secondary
            return UISwipeActionsConfiguration(actions: [archive])
        default:
            return nil
        }
    }
}

final class CompanionCell: UICollectionViewListCell {
    static var height: CGFloat { (62 * TypeScale.factor).rounded() }

    private let tile = UIView()
    private let glyph = StatusGlyph()
    private let icon = UIImageView()
    private let title = FadingLabel()
    private let detail = FadingLabel()
    private let trailing = UILabel()
    private let chevron = UIImageView(image: UIImage(systemName: "chevron.right", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .semibold)))
    private var accent = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        tile.layer.cornerRadius = 8
        tile.layer.cornerCurve = .continuous
        icon.contentMode = .center
        chevron.tintColor = Palette.tertiary
        chevron.contentMode = .center
        trailing.textAlignment = .right
        for v in [tile, title, detail, trailing, chevron] as [UIView] { contentView.addSubview(v) }
        tile.addSubview(icon)
        tile.addSubview(glyph)
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
    }

    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : .clear
        bg.cornerRadius = 16
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = accent ? (48 * TypeScale.factor).rounded() : Self.height
        return attrs
    }

    private func styleText(titleColor: UIColor = Palette.text) {
        title.font = Fonts.ui(.sansMedium, TypeScale.size(16))
        title.textColor = titleColor
        detail.font = Fonts.ui(.sans, TypeScale.size(13.5))
        detail.textColor = Palette.secondary
        trailing.font = Fonts.ui(.sansMedium, TypeScale.size(13))
    }

    func configure(agent row: SubagentRow) {
        accent = false
        styleText()
        let symbol = row.state == .failed ? "xmark" : "checkmark"
        icon.image = UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .bold))
        icon.tintColor = row.state == .failed ? Palette.danger : StatusTone.done
        tile.backgroundColor = row.state == .running ? Palette.accentSoft : row.state == .failed ? Palette.color(.dangerWash) : Palette.chip
        icon.isHidden = row.state == .running
        glyph.isHidden = row.state != .running
        glyph.kind = .spinner
        title.text = row.title
        let model = [row.model.map(SubagentFormat.model), row.kind].compactMap { $0 }.joined(separator: " · ")
        switch row.state {
        case .running:
            let since = Date(timeIntervalSince1970: Double(row.startedAtMs) / 1000)
            trailing.text = SubagentFormat.elapsed(since: since)
            trailing.textColor = StatusTone.working
            detail.text = row.tail ?? (model.isEmpty ? "Working" : model)
        case .done:
            trailing.text = nil
            detail.text = model.isEmpty ? "Finished" : model
        case .failed:
            trailing.text = nil
            detail.text = model.isEmpty ? "Didn't finish" : "Failed · \(model)"
        }
        chevron.isHidden = row.docId == nil
        accessibilityIdentifier = "companion-agent"
        accessibilityLabel = "\(row.title), \(row.state == .running ? "working" : row.state == .failed ? "failed" : "done")"
        setNeedsLayout()
    }

    func configure(terminal tab: TerminalTab, host: String) {
        accent = false
        styleText()
        tile.backgroundColor = Palette.chip
        icon.image = UIImage(systemName: "apple.terminal", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
        icon.tintColor = Palette.secondary
        icon.isHidden = false
        glyph.isHidden = true
        title.text = tab.name
        detail.text = "\(tab.folder) · \(host)"
        switch tab.phase {
        case .live, .connecting:
            trailing.text = "Live"
            trailing.textColor = StatusTone.done
        case .reconnecting:
            trailing.text = "Reconnecting"
            trailing.textColor = Palette.secondary
        case .exited, .gone:
            trailing.text = "Ended"
            trailing.textColor = Palette.tertiary
        }
        chevron.isHidden = false
        accessibilityIdentifier = "companion-terminal"
        accessibilityLabel = "\(tab.name), \(trailing.text ?? "")"
        setNeedsLayout()
    }

    func configure(teamNotesCount: Int, state: SubscriptionState) {
        accent = false
        styleText()
        tile.backgroundColor = Palette.accentSoft
        icon.image = UIImage(systemName: "note.text", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
        icon.tintColor = Palette.accent
        icon.isHidden = false
        glyph.isHidden = true
        title.text = "Team Notes"
        detail.text = "Human-only · Not visible to coding agent"
        if let feed = MultiplayerFormat.feedStateDescription(state) {
            trailing.text = feed.text
            trailing.textColor = feed.color
        } else {
            trailing.text = teamNotesCount > 0 ? "\(teamNotesCount)" : "Open"
            trailing.textColor = Palette.secondary
        }
        chevron.isHidden = false
        accessibilityIdentifier = "companion-team-notes"
        accessibilityLabel = "Team Notes, \(teamNotesCount) notes, human-only"
        setNeedsLayout()
    }

    func configure(action: CompanionsViewController.Action, busy: Bool) {
        accent = true
        styleText(titleColor: Palette.accent)
        tile.backgroundColor = Palette.accentSoft
        let (symbol, text) = switch action {
        case .newSideChat: ("plus", "New side chat")
        case .fork: ("arrow.triangle.branch", busy ? "Forking…" : "Fork into side chat")
        case .forkSession: ("square.on.square", "Fork session…")
        case .newTerminal: ("plus", "New terminal")
        }
        icon.image = UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .bold))
        icon.tintColor = Palette.accent
        icon.isHidden = busy
        glyph.isHidden = !busy
        glyph.kind = .spinner
        title.text = text
        detail.text = nil
        trailing.text = nil
        chevron.isHidden = true
        accessibilityIdentifier = "companion-action-\(action)"
        accessibilityLabel = text
        accessibilityTraits = .button
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let left: CGFloat = 20
        let side: CGFloat = accent ? 26 : 30
        tile.frame = CGRect(x: left, y: (b.height - side) / 2, width: side, height: side)
        icon.frame = tile.bounds
        glyph.frame = CGRect(x: (side - 12) / 2, y: (side - 12) / 2, width: 12, height: 12)
        let textX = left + side + 12
        let chevronW: CGFloat = chevron.isHidden ? 0 : 18
        let trailingW = ceil(trailing.intrinsicContentSize.width)
        let right = b.width - 20 - chevronW - (trailingW > 0 ? trailingW + 10 : 0)
        chevron.frame = CGRect(x: b.width - 20 - 12, y: (b.height - 16) / 2, width: 12, height: 16)
        trailing.frame = CGRect(x: right + 10, y: 0, width: trailingW, height: b.height)
        if detail.text?.isEmpty ?? true {
            title.frame = CGRect(x: textX, y: 0, width: max(0, right - textX), height: b.height)
            detail.frame = .zero
        } else {
            let th = ceil(title.font.lineHeight)
            let dh = ceil(detail.font.lineHeight)
            let top = (b.height - th - dh - 3) / 2
            title.frame = CGRect(x: textX, y: top, width: max(0, right - textX), height: th)
            detail.frame = CGRect(x: textX, y: top + th + 3, width: max(0, right - textX), height: dh)
            trailing.frame = CGRect(x: right + 10, y: top, width: trailingW, height: th)
        }
    }
}

final class CompanionHeaderCell: UICollectionViewListCell {
    private let title = UILabel()
    private var button: UIButton?

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.font = Fonts.ui(.sansSemibold, 13)
        title.textColor = Palette.secondary
        contentView.addSubview(title)
        var bg = UIBackgroundConfiguration.clear()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = 46
        return attrs
    }

    func configure(title text: String, button: UIButton?) {
        title.text = text
        self.button?.removeFromSuperview()
        self.button = button
        if let button { contentView.addSubview(button) }
        accessibilityTraits = .header
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let side: CGFloat = 28
        button?.frame = CGRect(x: b.width - 18 - side, y: b.height - side - 4, width: side, height: side)
        title.frame = CGRect(x: 20, y: b.height - 22 - 6, width: b.width - 80, height: 22)
    }
}
