import UIKit

final class ForkSheetViewController: UIViewController, UICollectionViewDelegate {
    private enum Section: Int {
        case cloud
        case local
    }

    private enum Item: Hashable {
        case cloudOrg
        case cloudPersonal
        case worktreeToggle
        case localSpace(String)
        case emptyLocal
    }

    private let app: AppModel
    private let sourceChatId: String
    private let atMessageId: String?
    private let onForked: (String) -> Void

    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!
    private var spaces: [ProjectOption] = []
    private var createWorktree = true
    private var activeItem: Item?

    init(app: AppModel, sourceChatId: String, atMessageId: String? = nil, onForked: @escaping (String) -> Void) {
        self.app = app
        self.sourceChatId = sourceChatId
        self.atMessageId = atMessageId
        self.onForked = onForked
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var sharedItem: SharedChatItem? { app.sharedChat(sourceChatId) }
    private var sourceRow: SessionRow? { app.row(sourceChatId) }
    private var sourceBranch: String? { sharedItem?.branch ?? sourceRow?.branch }

    private var sourceRepo: String? {
        if let repo = sharedItem?.githubRepo, !repo.isEmpty { return repo }
        if let pid = sourceRow?.project?.id, let project = app.projectOptions.first(where: { $0.id == pid }) {
            return project.githubRepo
        }
        return nil
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.background
        spaces = app.localForkSpaces
        title = "Fork Session"
        let sourceTitle = sharedItem?.title ?? sourceRow?.title ?? "Session"
        navigationItem.subtitle = atMessageId != nil ? "\(sourceTitle) · At message" : sourceTitle
        navigationItem.largeTitleDisplayMode = .never
        navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .cancel, primaryAction: UIAction { [weak self] _ in
            self?.dismiss(animated: true)
        })

        var config = UICollectionLayoutListConfiguration(appearance: .insetGrouped)
        config.backgroundColor = .clear
        config.headerMode = .supplementary
        collectionView = UICollectionView(frame: view.bounds, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        collectionView.backgroundColor = .clear
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "fork-sheet-list"
        view.addSubview(collectionView)

        let cellReg = UICollectionView.CellRegistration<UICollectionViewListCell, Item> { [weak self] cell, _, item in
            self?.configure(cell, for: item)
        }
        let headerReg = UICollectionView.SupplementaryRegistration<UICollectionViewListCell>(elementKind: UICollectionView.elementKindSectionHeader) { [weak self] view, _, path in
            guard let self else { return }
            let section = self.dataSource.snapshot().sectionIdentifiers[path.section]
            var c = UIListContentConfiguration.groupedHeader()
            c.text = section == .cloud ? "Cloud" : "Local Projects"
            view.contentConfiguration = c
        }
        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            cv.dequeueConfiguredReusableCell(using: cellReg, for: path, item: item)
        }
        dataSource.supplementaryViewProvider = { cv, _, path in
            cv.dequeueConfiguredReusableSupplementary(using: headerReg, for: path)
        }
        reload()
    }

    private func reload() {
        var s = NSDiffableDataSourceSnapshot<Section, Item>()
        var cloudItems: [Item] = []
        if app.orgPolicies.orgCloudEnabled && app.orgFeatures.orgCloud { cloudItems.append(.cloudOrg) }
        if app.cloud.available || app.isDemo { cloudItems.append(.cloudPersonal) }
        if !cloudItems.isEmpty {
            s.appendSections([.cloud])
            s.appendItems(cloudItems, toSection: .cloud)
        }
        s.appendSections([.local])
        if spaces.isEmpty {
            s.appendItems([.emptyLocal], toSection: .local)
        } else {
            var localItems: [Item] = []
            if spaces.contains(where: \.git) { localItems.append(.worktreeToggle) }
            localItems += spaces.map { .localSpace($0.id) }
            s.appendItems(localItems, toSection: .local)
        }
        dataSource.apply(s, animatingDifferences: false)
    }

    private func configure(_ cell: UICollectionViewListCell, for item: Item) {
        var c = UIListContentConfiguration.subtitleCell()
        c.textProperties.font = Fonts.ui(.sansMedium, 16)
        c.textProperties.color = Palette.text
        c.secondaryTextProperties.font = Fonts.ui(.sans, 13)
        c.secondaryTextProperties.color = Palette.secondary
        var bg = UIBackgroundConfiguration.listGroupedCell()
        bg.backgroundColor = Palette.elevated
        cell.backgroundConfiguration = bg
        let busy = activeItem == item

        switch item {
        case .cloudOrg:
            c.text = "Org Cloud"
            let branchNote = sourceBranch.map { "Branch \($0)" }
            c.secondaryText = [sourceRepo ?? "Isolated organization sandbox", branchNote].compactMap { $0 }.joined(separator: " · ")
            c.image = UIImage(systemName: "building.2")
            c.imageProperties.tintColor = Palette.accent
            cell.accessories = busy ? [spinnerAccessory()] : [.disclosureIndicator()]
            cell.accessibilityIdentifier = "fork-org-cloud"
        case .cloudPersonal:
            c.text = "Personal Cloud"
            let branchNote = sourceBranch.map { "Branch \($0)" }
            c.secondaryText = [sourceRepo ?? "Your cloud workspace", branchNote].compactMap { $0 }.joined(separator: " · ")
            c.image = UIImage(systemName: "cloud")
            c.imageProperties.tintColor = Palette.accent
            cell.accessories = busy ? [spinnerAccessory()] : [.disclosureIndicator()]
            cell.accessibilityIdentifier = "fork-personal-cloud"
        case .worktreeToggle:
            c.text = "Create git worktree"
            c.secondaryText = "Keep forked changes isolated on a dedicated worktree"
            c.image = UIImage(systemName: "arrow.triangle.branch")
            c.imageProperties.tintColor = Palette.secondary
            let toggle = UISwitch()
            toggle.isOn = createWorktree
            toggle.isEnabled = activeItem == nil
            toggle.onTintColor = Palette.accent
            toggle.accessibilityIdentifier = "fork-worktree-toggle"
            toggle.addAction(UIAction { [weak self, weak toggle] _ in
                self?.createWorktree = toggle?.isOn ?? true
            }, for: .valueChanged)
            cell.accessories = [.customView(configuration: .init(customView: toggle, placement: .trailing()))]
        case let .localSpace(id):
            if let space = spaces.first(where: { $0.id == id }) {
                c.text = space.name
                let status = space.online ? space.deviceName : "\(space.deviceName) (offline)"
                c.secondaryText = [status, space.path].joined(separator: " · ")
                c.image = ProjectTile.image(name: space.name, colorIndex: space.colorIndex, side: 24)
            }
            cell.accessories = busy ? [spinnerAccessory()] : [.disclosureIndicator()]
            cell.accessibilityIdentifier = "fork-space-\(id)"
        case .emptyLocal:
            c.text = "No local projects available"
            c.textProperties.color = Palette.tertiary
            c.secondaryText = "Connect a Mac or desktop workspace to fork locally."
            c.image = UIImage(systemName: "folder")
            c.imageProperties.tintColor = Palette.tertiary
            cell.accessories = []
        }
        cell.contentConfiguration = c
    }

    private func spinnerAccessory() -> UICellAccessory {
        let spinner = UIActivityIndicatorView(style: .medium)
        spinner.startAnimating()
        return .customView(configuration: .init(customView: spinner, placement: .trailing()))
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        guard activeItem == nil, let item = dataSource.itemIdentifier(for: indexPath) else { return false }
        switch item {
        case .cloudOrg, .cloudPersonal, .localSpace: return true
        case .worktreeToggle, .emptyLocal: return false
        }
    }

    func collectionView(_ collectionView: UICollectionView, didSelectItemAt indexPath: IndexPath) {
        collectionView.deselectItem(at: indexPath, animated: true)
        guard activeItem == nil, let item = dataSource.itemIdentifier(for: indexPath) else { return }
        let target: ForkTarget
        switch item {
        case .cloudOrg:
            target = .cloud(repoUrl: sourceRepo, branch: sourceBranch, scope: .org)
        case .cloudPersonal:
            target = .cloud(repoUrl: sourceRepo, branch: sourceBranch, scope: .personal)
        case let .localSpace(spaceId):
            let space = spaces.first { $0.id == spaceId }
            let useWorktree = (space?.git == true) && createWorktree
            target = .localSpace(spaceId: spaceId, branch: sourceBranch, createWorktree: useWorktree)
        case .worktreeToggle, .emptyLocal:
            return
        }
        runFork(item: item, target: target)
    }

    private func runFork(item: Item, target: ForkTarget) {
        activeItem = item
        reconfigure(item)
        Task { @MainActor [weak self] in
            guard let self else { return }
            do {
                let result = try await self.app.forkChat(sourceChatId: self.sourceChatId, target: target, atMessageId: self.atMessageId)
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                let newChatId = result.chatId
                let onForked = self.onForked
                self.dismiss(animated: true) {
                    onForked(newChatId)
                }
            } catch {
                self.activeItem = nil
                self.reconfigure(item)
                Toast.show(
                    MultiplayerFormat.errorMessage(error, fallbackReason: self.sharedItem?.ownerDrivenReason),
                    in: self.view.window
                )
            }
        }
    }

    private func reconfigure(_ item: Item) {
        var s = dataSource.snapshot()
        guard s.indexOfItem(item) != nil else { return }
        s.reconfigureItems([item])
        dataSource.apply(s, animatingDifferences: false)
    }
}
