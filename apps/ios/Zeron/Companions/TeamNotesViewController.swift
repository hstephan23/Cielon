import UIKit

final class TeamNotesViewController: UIViewController, UICollectionViewDelegate, UITextViewDelegate {
    private enum Section: Int {
        case notes
    }

    private enum Item: Hashable {
        case note(String)
        case empty
    }

    private let app: AppModel
    let chatId: String
    private let source: SessionSource?
    private let inSheet: Bool

    private let bannerContainer = UIView()
    private let statusBar = UIView()
    private let statusGlyph = StatusGlyph()
    private let statusLabel = UILabel()
    private var statusHeight: NSLayoutConstraint!

    private var collectionView: UICollectionView!
    private var dataSource: UICollectionViewDiffableDataSource<Section, Item>!

    private let inputDock = UIView()
    private let readOnlyNotice = UIView()
    private let readOnlyIcon = UIImageView()
    private let readOnlyLabel = UILabel()
    private let replyBar = UIView()
    private let replyLabel = UILabel()
    private let inputGlass = Glass.surface(interactive: false, radius: 22)
    private let textView = UITextView()
    private let placeholderLabel = UILabel()
    private let sendButton = UIButton(type: .system)
    private let sendSpinner = UIActivityIndicatorView(style: .medium)
    private var textHeight: NSLayoutConstraint!

    private var commentsById: [String: SessionComment] = [:]
    private var replyToMessageId: String?
    private var submitting = false
    private var lastReadOnlyNotice: String?
    private var tokens: [AnyObject] = []

    init(app: AppModel, chatId: String, source: SessionSource? = nil, inSheet: Bool = false) {
        self.app = app
        self.chatId = chatId
        self.source = source ?? SessionViewController.live(chatId)?.sessionSource ?? app.sessionSource(chatId)
        self.inSheet = inSheet
        super.init(nibName: nil, bundle: nil)
    }

    required init?(coder: NSCoder) { fatalError() }

    private var sharedItem: SharedChatItem? { app.sharedChat(chatId) }

    private var currentBannerState: MultiplayerBannerState {
        let shared = sharedItem
        let role = source?.shareRole ?? shared?.role ?? .owner
        let archived = (source?.isArchived ?? false) || (shared?.archived ?? false)
        let removalReason = source?.shareRemovalReason
        let frozen = (source?.isFrozen ?? false) || (shared?.frozen ?? false)
        let odr = MultiplayerFormat.normalizedOwnerDrivenReason(
            source?.ownerDrivenReason ?? shared?.ownerDrivenReason
        )
        let readOnly = (source?.isReadOnly ?? shared?.readOnly ?? false)
            || removalReason != nil
            || (archived && role != .owner)
            || (odr != nil && role != .owner)
        return MultiplayerBannerState.resolve(
            shareRole: role,
            isReadOnly: readOnly,
            isFrozen: frozen,
            isArchived: archived,
            shareRemovalReason: removalReason,
            canFork: app.orgFeatures.driving,
            ownerDrivenReason: odr
        )
    }

    private var readOnlyReasonText: String? {
        currentBannerState.teamNotesReadOnlyReason
    }

    private var isNotesReadOnly: Bool {
        readOnlyReasonText != nil
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = inSheet ? .clear : Palette.background
        navigationItem.title = "Team Notes"
        let sessionTitle = app.row(chatId)?.title ?? sharedItem?.title ?? "Session"
        navigationItem.subtitle = sessionTitle
        navigationItem.largeTitleDisplayMode = .never
        if inSheet {
            navigationItem.rightBarButtonItem = UIBarButtonItem(systemItem: .close, primaryAction: UIAction { [weak self] _ in
                self?.dismiss(animated: true)
            })
        }

        buildBanner()
        buildStatusBar()
        buildCollectionView()
        buildInputDock()
        layoutHierarchy()

        tokens.append(app.observeSession(chatId) { [weak self] in self?.reload(animated: true) })
        tokens.append(app.observe { [weak self] in self?.reload(animated: true) })
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (self: TeamNotesViewController, _) in
            self.bannerContainer.layer.borderColor = Palette.accent.withAlphaComponent(0.25).resolvedColor(with: self.traitCollection).cgColor
        }
        reload(animated: false)
    }

    override var keyCommands: [UIKeyCommand]? {
        [UIKeyCommand(title: "Post Team Note", action: #selector(commandReturn), input: "\r", modifierFlags: .command)]
    }

    @objc private func commandReturn() {
        submitNote()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        if textView.isFirstResponder {
            textView.resignFirstResponder()
        }
        restoreViewingPresenceIfShared()
    }

    private func buildBanner() {
        bannerContainer.backgroundColor = Palette.accentSoft
        bannerContainer.layer.cornerRadius = 14
        bannerContainer.layer.cornerCurve = .continuous
        bannerContainer.layer.borderWidth = 1 / max(1, traitCollection.displayScale)
        bannerContainer.layer.borderColor = Palette.accent.withAlphaComponent(0.25).resolvedColor(with: traitCollection).cgColor
        bannerContainer.translatesAutoresizingMaskIntoConstraints = false

        let icon = UIImageView(image: UIImage(systemName: "eye.slash.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)))
        icon.tintColor = Palette.accent
        icon.contentMode = .scaleAspectFit
        icon.setContentHuggingPriority(.required, for: .horizontal)

        let label = UILabel()
        label.text = "Team Notes — Human-only discussion. Not visible to the coding agent."
        label.font = Fonts.ui(.sansSemibold, 13)
        label.textColor = Palette.text
        label.numberOfLines = 0
        label.accessibilityIdentifier = "team-notes-human-only-banner"

        let row = UIStackView(arrangedSubviews: [icon, label])
        row.axis = .horizontal
        row.alignment = .top
        row.spacing = 10
        row.translatesAutoresizingMaskIntoConstraints = false
        bannerContainer.addSubview(row)
        NSLayoutConstraint.activate([
            icon.widthAnchor.constraint(equalToConstant: 18),
            icon.heightAnchor.constraint(equalToConstant: 18),
            row.topAnchor.constraint(equalTo: bannerContainer.topAnchor, constant: 10),
            row.bottomAnchor.constraint(equalTo: bannerContainer.bottomAnchor, constant: -10),
            row.leadingAnchor.constraint(equalTo: bannerContainer.leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: bannerContainer.trailingAnchor, constant: -12),
        ])
    }

    private func buildStatusBar() {
        statusBar.translatesAutoresizingMaskIntoConstraints = false
        statusBar.clipsToBounds = true
        statusGlyph.translatesAutoresizingMaskIntoConstraints = false
        statusLabel.font = Fonts.ui(.sansMedium, 12.5)
        statusLabel.textColor = Palette.secondary
        statusLabel.numberOfLines = 1
        statusLabel.translatesAutoresizingMaskIntoConstraints = false

        let row = UIStackView(arrangedSubviews: [statusGlyph, statusLabel])
        row.axis = .horizontal
        row.spacing = 7
        row.alignment = .center
        row.translatesAutoresizingMaskIntoConstraints = false
        statusBar.addSubview(row)
        statusHeight = statusBar.heightAnchor.constraint(equalToConstant: 0)
        NSLayoutConstraint.activate([
            statusHeight,
            statusGlyph.widthAnchor.constraint(equalToConstant: 12),
            statusGlyph.heightAnchor.constraint(equalToConstant: 12),
            row.leadingAnchor.constraint(equalTo: statusBar.leadingAnchor, constant: 16),
            row.trailingAnchor.constraint(lessThanOrEqualTo: statusBar.trailingAnchor, constant: -16),
            row.centerYAnchor.constraint(equalTo: statusBar.centerYAnchor),
        ])
    }

    private func buildCollectionView() {
        var config = UICollectionLayoutListConfiguration(appearance: .plain)
        config.backgroundColor = .clear
        config.showsSeparators = false
        collectionView = UICollectionView(frame: .zero, collectionViewLayout: UICollectionViewCompositionalLayout.list(using: config))
        collectionView.translatesAutoresizingMaskIntoConstraints = false
        collectionView.backgroundColor = .clear
        collectionView.keyboardDismissMode = .interactive
        collectionView.delegate = self
        collectionView.accessibilityIdentifier = "team-notes-list"

        let noteReg = UICollectionView.CellRegistration<TeamNoteCell, String> { [weak self] cell, _, id in
            guard let self, let comment = self.commentsById[id] else { return }
            let shared = self.sharedItem
            let author = MultiplayerFormat.userLabel(
                comment.authorUserId,
                currentUserId: self.app.currentUserId,
                ownerUserId: shared?.ownerUserId,
                ownerName: shared?.ownerName
            )
            let isOwn = self.app.currentUserId.map { !$0.isEmpty && $0 == comment.authorUserId } ?? false
            let canModify = isOwn && !self.isNotesReadOnly
            let replyPreview = comment.replyToMessageId.flatMap { self.source?.messageText(entryId: $0) }
            cell.configure(comment: comment, authorName: author, isOwn: isOwn, canModify: canModify, replyPreview: replyPreview)
            cell.onEdit = { [weak self] in self?.promptEdit(comment) }
            cell.onDelete = { [weak self] in self?.confirmDeleteNote(comment) }
        }

        let emptyReg = UICollectionView.CellRegistration<UICollectionViewListCell, Item> { [weak self] cell, _, _ in
            var c = UIListContentConfiguration.subtitleCell()
            switch self?.currentBannerState {
            case .deleted:
                c.text = "This shared chat was deleted"
                c.secondaryText = "Team Notes are read-only."
            case .accessRevoked:
                c.text = "Access removed"
                c.secondaryText = "Team Notes are read-only."
            case .archivedReadOnly:
                c.text = "This shared chat is archived"
                c.secondaryText = "Team Notes are read-only."
            default:
                c.text = "No team notes yet"
                c.secondaryText = "Discuss this session with teammates. Notes stay private from the coding agent."
            }
            c.textProperties.font = Fonts.ui(.sansSemibold, 16)
            c.textProperties.color = Palette.secondary
            c.textProperties.alignment = .center
            c.secondaryTextProperties.font = Fonts.ui(.sans, 14)
            c.secondaryTextProperties.color = Palette.tertiary
            c.secondaryTextProperties.alignment = .center
            c.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 40, leading: 28, bottom: 20, trailing: 28)
            cell.contentConfiguration = c
            var bg = UIBackgroundConfiguration.clear()
            bg.backgroundColor = .clear
            cell.backgroundConfiguration = bg
        }

        dataSource = UICollectionViewDiffableDataSource(collectionView: collectionView) { cv, path, item in
            switch item {
            case let .note(id): cv.dequeueConfiguredReusableCell(using: noteReg, for: path, item: id)
            case .empty: cv.dequeueConfiguredReusableCell(using: emptyReg, for: path, item: item)
            }
        }
    }

    private func buildInputDock() {
        inputDock.translatesAutoresizingMaskIntoConstraints = false

        readOnlyNotice.isHidden = true
        readOnlyNotice.backgroundColor = Palette.controlFill
        readOnlyNotice.layer.cornerRadius = 14
        readOnlyNotice.layer.cornerCurve = .continuous
        readOnlyNotice.translatesAutoresizingMaskIntoConstraints = false
        readOnlyNotice.accessibilityIdentifier = "team-notes-readonly-banner"

        readOnlyIcon.contentMode = .scaleAspectFit
        readOnlyIcon.setContentHuggingPriority(.required, for: .horizontal)
        readOnlyLabel.font = Fonts.ui(.sansMedium, 13)
        readOnlyLabel.textColor = Palette.text
        readOnlyLabel.numberOfLines = 0
        let readOnlyStack = UIStackView(arrangedSubviews: [readOnlyIcon, readOnlyLabel])
        readOnlyStack.axis = .horizontal
        readOnlyStack.alignment = .center
        readOnlyStack.spacing = 8
        readOnlyStack.translatesAutoresizingMaskIntoConstraints = false
        readOnlyNotice.addSubview(readOnlyStack)
        NSLayoutConstraint.activate([
            readOnlyIcon.widthAnchor.constraint(equalToConstant: 16),
            readOnlyIcon.heightAnchor.constraint(equalToConstant: 16),
            readOnlyStack.topAnchor.constraint(equalTo: readOnlyNotice.topAnchor, constant: 10),
            readOnlyStack.bottomAnchor.constraint(equalTo: readOnlyNotice.bottomAnchor, constant: -10),
            readOnlyStack.leadingAnchor.constraint(equalTo: readOnlyNotice.leadingAnchor, constant: 12),
            readOnlyStack.trailingAnchor.constraint(equalTo: readOnlyNotice.trailingAnchor, constant: -12),
        ])

        replyBar.isHidden = true
        replyBar.backgroundColor = Palette.controlFill
        replyBar.layer.cornerRadius = 10
        replyBar.layer.cornerCurve = .continuous
        replyBar.translatesAutoresizingMaskIntoConstraints = false
        replyLabel.font = Fonts.ui(.sansMedium, 12)
        replyLabel.textColor = Palette.secondary
        let clearReply = UIButton(type: .system)
        clearReply.setImage(UIImage(systemName: "xmark.circle.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .semibold)), for: .normal)
        clearReply.tintColor = Palette.tertiary
        clearReply.addAction(UIAction { [weak self] _ in self?.setReplyTarget(nil) }, for: .touchUpInside)
        let replyStack = UIStackView(arrangedSubviews: [replyLabel, UIView(), clearReply])
        replyStack.axis = .horizontal
        replyStack.alignment = .center
        replyStack.spacing = 6
        replyStack.translatesAutoresizingMaskIntoConstraints = false
        replyBar.addSubview(replyStack)
        NSLayoutConstraint.activate([
            replyStack.topAnchor.constraint(equalTo: replyBar.topAnchor, constant: 6),
            replyStack.bottomAnchor.constraint(equalTo: replyBar.bottomAnchor, constant: -6),
            replyStack.leadingAnchor.constraint(equalTo: replyBar.leadingAnchor, constant: 12),
            replyStack.trailingAnchor.constraint(equalTo: replyBar.trailingAnchor, constant: -10),
        ])

        inputGlass.translatesAutoresizingMaskIntoConstraints = false
        let content = inputGlass.contentView

        let font = Fonts.ui(.sans, 15.5)
        textView.font = font
        textView.textColor = Palette.text
        textView.tintColor = Palette.accent
        textView.backgroundColor = .clear
        textView.delegate = self
        textView.isScrollEnabled = false
        textView.textContainerInset = UIEdgeInsets(top: 11, left: 0, bottom: 11, right: 0)
        textView.textContainer.lineFragmentPadding = 0
        textView.translatesAutoresizingMaskIntoConstraints = false
        textView.accessibilityIdentifier = "team-notes-input"

        placeholderLabel.text = "Add a team note…"
        placeholderLabel.font = font
        placeholderLabel.textColor = Palette.tertiary
        placeholderLabel.isUserInteractionEnabled = false
        placeholderLabel.translatesAutoresizingMaskIntoConstraints = false

        var cfg = UIButton.Configuration.filled()
        cfg.cornerStyle = .capsule
        cfg.baseBackgroundColor = Palette.controlFill
        cfg.baseForegroundColor = Palette.tertiary
        cfg.image = UIImage(systemName: "arrow.up", withConfiguration: UIImage.SymbolConfiguration(pointSize: 14, weight: .bold))
        cfg.contentInsets = .zero
        sendButton.configuration = cfg
        sendButton.isEnabled = false
        sendButton.translatesAutoresizingMaskIntoConstraints = false
        sendButton.accessibilityIdentifier = "team-notes-send"
        sendButton.accessibilityLabel = "Post team note"
        sendButton.addAction(UIAction { [weak self] _ in self?.submitNote() }, for: .touchUpInside)

        sendSpinner.hidesWhenStopped = true
        sendSpinner.translatesAutoresizingMaskIntoConstraints = false

        content.addSubview(textView)
        content.addSubview(placeholderLabel)
        content.addSubview(sendButton)
        content.addSubview(sendSpinner)

        textHeight = textView.heightAnchor.constraint(equalToConstant: 42)
        NSLayoutConstraint.activate([
            textView.topAnchor.constraint(equalTo: content.topAnchor),
            textView.bottomAnchor.constraint(equalTo: content.bottomAnchor),
            textView.leadingAnchor.constraint(equalTo: content.leadingAnchor, constant: 16),
            textView.trailingAnchor.constraint(equalTo: sendButton.leadingAnchor, constant: -8),
            textHeight,
            placeholderLabel.leadingAnchor.constraint(equalTo: textView.leadingAnchor),
            placeholderLabel.trailingAnchor.constraint(lessThanOrEqualTo: textView.trailingAnchor),
            placeholderLabel.topAnchor.constraint(equalTo: textView.topAnchor, constant: 11),
            sendButton.trailingAnchor.constraint(equalTo: content.trailingAnchor, constant: -6),
            sendButton.bottomAnchor.constraint(equalTo: content.bottomAnchor, constant: -6),
            sendButton.widthAnchor.constraint(equalToConstant: 32),
            sendButton.heightAnchor.constraint(equalToConstant: 32),
            sendSpinner.centerXAnchor.constraint(equalTo: sendButton.centerXAnchor),
            sendSpinner.centerYAnchor.constraint(equalTo: sendButton.centerYAnchor),
        ])

        let dockStack = UIStackView(arrangedSubviews: [readOnlyNotice, replyBar, inputGlass])
        dockStack.axis = .vertical
        dockStack.spacing = 6
        dockStack.translatesAutoresizingMaskIntoConstraints = false
        inputDock.addSubview(dockStack)
        NSLayoutConstraint.activate([
            dockStack.topAnchor.constraint(equalTo: inputDock.topAnchor),
            dockStack.bottomAnchor.constraint(equalTo: inputDock.bottomAnchor),
            dockStack.leadingAnchor.constraint(equalTo: inputDock.leadingAnchor),
            dockStack.trailingAnchor.constraint(equalTo: inputDock.trailingAnchor),
        ])
    }

    private func layoutHierarchy() {
        view.addSubview(bannerContainer)
        view.addSubview(statusBar)
        view.addSubview(collectionView)
        view.addSubview(inputDock)

        NSLayoutConstraint.activate([
            bannerContainer.topAnchor.constraint(equalTo: view.safeAreaLayoutGuide.topAnchor, constant: 8),
            bannerContainer.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 14),
            bannerContainer.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -14),

            statusBar.topAnchor.constraint(equalTo: bannerContainer.bottomAnchor, constant: 4),
            statusBar.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor),
            statusBar.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor),

            collectionView.topAnchor.constraint(equalTo: statusBar.bottomAnchor, constant: 4),
            collectionView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            collectionView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            collectionView.bottomAnchor.constraint(equalTo: inputDock.topAnchor, constant: -8),

            inputDock.leadingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.leadingAnchor, constant: 12),
            inputDock.trailingAnchor.constraint(equalTo: view.safeAreaLayoutGuide.trailingAnchor, constant: -12),
        ])
        _ = pinAboveKeyboard(inputDock)
    }

    private func reload(animated: Bool) {
        let bannerState = currentBannerState
        let readOnlyReason = bannerState.teamNotesReadOnlyReason
        let readOnlyChanged = readOnlyReason != lastReadOnlyNotice
        lastReadOnlyNotice = readOnlyReason
        applyReadOnlyDock(state: bannerState, reason: readOnlyReason)

        let state = source?.commentsState ?? .ready
        if readOnlyReason == nil, let desc = MultiplayerFormat.notesFeedStateDescription(state) {
            statusGlyph.kind = desc.kind
            statusLabel.text = desc.text
            statusLabel.textColor = desc.color
            statusHeight.constant = 24
        } else {
            statusGlyph.kind = .none
            statusHeight.constant = 0
        }

        let sorted = (source?.comments ?? []).sorted { a, b in
            if a.seq != b.seq { return a.seq < b.seq }
            if a.createdAt != b.createdAt { return a.createdAt < b.createdAt }
            return a.id < b.id
        }
        let old = commentsById
        commentsById = Dictionary(sorted.map { ($0.id, $0) }, uniquingKeysWith: { _, latest in latest })

        var s = NSDiffableDataSourceSnapshot<Section, Item>()
        s.appendSections([.notes])
        let existing = Set(dataSource.snapshot().itemIdentifiers)
        if sorted.isEmpty {
            s.appendItems([.empty], toSection: .notes)
            if readOnlyChanged, existing.contains(.empty) {
                s.reconfigureItems([.empty])
            }
        } else {
            let items = sorted.map { Item.note($0.id) }
            s.appendItems(items, toSection: .notes)
            let changed = sorted.filter { readOnlyChanged || old[$0.id] != $0 }.map { Item.note($0.id) }
            s.reconfigureItems(changed.filter { existing.contains($0) })
        }
        dataSource.apply(s, animatingDifferences: animated && view.window != nil)
    }

    private func applyReadOnlyDock(state: MultiplayerBannerState, reason: String?) {
        let locked = reason != nil
        readOnlyNotice.isHidden = !locked
        inputGlass.isHidden = locked
        textView.isEditable = !locked
        if locked {
            if textView.isFirstResponder {
                textView.resignFirstResponder()
            }
            if replyToMessageId != nil {
                setReplyTarget(nil)
            }
            readOnlyLabel.text = reason
            let symbol: String
            let tint: UIColor
            switch state {
            case .deleted:
                symbol = "trash.fill"
                tint = Palette.danger
            case .accessRevoked:
                symbol = "hand.raised.fill"
                tint = Palette.warning
            default:
                symbol = "archivebox.fill"
                tint = Palette.secondary
            }
            readOnlyIcon.image = UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
            readOnlyIcon.tintColor = tint
        }
        updateSendState()
    }

    func setReplyTarget(_ messageId: String?) {
        replyToMessageId = messageId?.trimmingCharacters(in: .whitespacesAndNewlines)
        if let id = replyToMessageId, !id.isEmpty {
            let snippet = source?.messageText(entryId: id)
            replyLabel.text = "Replying to: \(snippet ?? id)"
            replyBar.isHidden = false
        } else {
            replyToMessageId = nil
            replyBar.isHidden = true
        }
    }

    private func updateSendState() {
        let hasText = !textView.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        placeholderLabel.isHidden = !textView.text.isEmpty
        sendButton.isHidden = submitting
        if submitting {
            sendSpinner.startAnimating()
        } else {
            sendSpinner.stopAnimating()
        }
        sendButton.isEnabled = !submitting && !isNotesReadOnly && hasText && source != nil
        var cfg = sendButton.configuration ?? UIButton.Configuration.filled()
        cfg.baseBackgroundColor = sendButton.isEnabled ? Palette.accent : Palette.controlFill
        cfg.baseForegroundColor = sendButton.isEnabled ? .white : Palette.tertiary
        sendButton.configuration = cfg
    }

    func textViewDidBeginEditing(_ textView: UITextView) {
        guard !isNotesReadOnly, let source, source.isSharedSession else { return }
        Task { try? await source.setPresence(state: .commenting) }
    }

    func textViewDidEndEditing(_ textView: UITextView) {
        restoreViewingPresenceIfShared()
    }

    func textViewDidChange(_ textView: UITextView) {
        updateSendState()
        let width = max(40, textView.bounds.width)
        let fitting = textView.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height
        let lineHeight = textView.font?.lineHeight ?? 20
        let insets = textView.textContainerInset.top + textView.textContainerInset.bottom
        let maxHeight = lineHeight * 4 + insets
        textView.isScrollEnabled = fitting > maxHeight
        textHeight.constant = min(max(42, fitting), maxHeight)
    }

    private func restoreViewingPresenceIfShared() {
        guard !isNotesReadOnly, let source, source.isSharedSession else { return }
        Task { try? await source.setPresence(state: .viewing) }
    }

    private func submitNote() {
        guard !submitting, !isNotesReadOnly, let source else { return }
        let body = textView.text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !body.isEmpty else { return }
        let replyId = replyToMessageId
        submitting = true
        updateSendState()
        Task { @MainActor [weak self] in
            guard let self else { return }
            defer {
                self.submitting = false
                self.updateSendState()
            }
            do {
                _ = try await source.postComment(body: body, replyToMessageId: replyId)
                UINotificationFeedbackGenerator().notificationOccurred(.success)
                self.textView.text = ""
                self.textViewDidChange(self.textView)
                self.setReplyTarget(nil)
                self.reload(animated: true)
                self.scrollToLatest()
                if !self.textView.isFirstResponder {
                    self.restoreViewingPresenceIfShared()
                }
            } catch {
                Toast.show(CloudStore.message(error), in: self.view.window)
            }
        }
    }

    private func scrollToLatest() {
        let count = dataSource.snapshot().numberOfItems(inSection: .notes)
        guard count > 0 else { return }
        let path = IndexPath(item: count - 1, section: 0)
        collectionView.scrollToItem(at: path, at: .bottom, animated: true)
    }

    private func promptEdit(_ comment: SessionComment) {
        guard !isNotesReadOnly, comment.deletedAt == nil, let source else { return }
        let alert = UIAlertController(title: "Edit Note", message: nil, preferredStyle: .alert)
        alert.addTextField { $0.text = comment.body }
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Save", style: .default) { [weak self] _ in
            let updated = alert.textFields?.first?.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            guard !updated.isEmpty, updated != comment.body else { return }
            Task { @MainActor [weak self] in
                do {
                    _ = try await source.editComment(commentId: comment.id, body: updated)
                    self?.reload(animated: true)
                } catch {
                    Toast.show(CloudStore.message(error), in: self?.view.window)
                }
            }
        })
        present(alert, animated: true)
    }

    private func confirmDeleteNote(_ comment: SessionComment) {
        guard !isNotesReadOnly, comment.deletedAt == nil, let source else { return }
        let alert = UIAlertController(title: "Delete note?", message: "This removes the note for everyone in this shared session.", preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel))
        alert.addAction(UIAlertAction(title: "Delete", style: .destructive) { [weak self] _ in
            Task { @MainActor [weak self] in
                do {
                    try await source.deleteComment(commentId: comment.id)
                    self?.reload(animated: true)
                } catch {
                    Toast.show(CloudStore.message(error), in: self?.view.window)
                }
            }
        })
        present(alert, animated: true)
    }

    func collectionView(_ collectionView: UICollectionView, shouldSelectItemAt indexPath: IndexPath) -> Bool {
        false
    }

    func collectionView(_ collectionView: UICollectionView, contextMenuConfigurationForItemsAt indexPaths: [IndexPath], point: CGPoint) -> UIContextMenuConfiguration? {
        guard let path = indexPaths.first,
              case let .note(id) = dataSource.itemIdentifier(for: path),
              let comment = commentsById[id],
              comment.deletedAt == nil
        else { return nil }
        let isOwn = app.currentUserId.map { !$0.isEmpty && $0 == comment.authorUserId } ?? false
        let canModify = isOwn && !isNotesReadOnly
        return UIContextMenuConfiguration(identifier: id as NSString, previewProvider: nil) { [weak self] _ in
            var actions: [UIMenuElement] = [
                UIAction(title: "Copy Note", image: UIImage(systemName: "doc.on.doc")) { _ in
                    UIPasteboard.general.string = comment.body
                },
            ]
            if canModify {
                actions.append(UIAction(title: "Edit…", image: UIImage(systemName: "pencil")) { _ in
                    self?.promptEdit(comment)
                })
                actions.append(UIAction(title: "Delete", image: UIImage(systemName: "trash"), attributes: .destructive) { _ in
                    self?.confirmDeleteNote(comment)
                })
            }
            return UIMenu(children: actions)
        }
    }
}

private final class TeamNoteCell: UICollectionViewListCell {
    var onEdit: (() -> Void)?
    var onDelete: (() -> Void)?

    private let card = UIView()
    private let authorLabel = UILabel()
    private let timeLabel = UILabel()
    private let actionsButton = UIButton(type: .system)
    private let replyLabel = UILabel()
    private let mentionsLabel = UILabel()
    private let bodyLabel = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        var bg = UIBackgroundConfiguration.clear()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg

        card.backgroundColor = Palette.elevated
        card.layer.cornerRadius = 16
        card.layer.cornerCurve = .continuous
        card.layer.borderWidth = 1 / max(1, traitCollection.displayScale)
        card.layer.borderColor = Palette.hairline.resolvedColor(with: traitCollection).cgColor
        card.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(card)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: TeamNoteCell, _) in
            cell.card.layer.borderColor = Palette.hairline.resolvedColor(with: cell.traitCollection).cgColor
        }

        authorLabel.font = Fonts.ui(.sansSemibold, 13.5)
        authorLabel.textColor = Palette.text
        timeLabel.font = Fonts.ui(.sans, 12)
        timeLabel.textColor = Palette.tertiary

        var menuCfg = UIButton.Configuration.plain()
        menuCfg.image = UIImage(systemName: "ellipsis", withConfiguration: UIImage.SymbolConfiguration(pointSize: 12, weight: .semibold))
        menuCfg.baseForegroundColor = Palette.tertiary
        menuCfg.contentInsets = NSDirectionalEdgeInsets(top: 4, leading: 6, bottom: 4, trailing: 6)
        actionsButton.configuration = menuCfg
        actionsButton.showsMenuAsPrimaryAction = true

        let header = UIStackView(arrangedSubviews: [authorLabel, timeLabel, UIView(), actionsButton])
        header.axis = .horizontal
        header.alignment = .center
        header.spacing = 6

        replyLabel.font = Fonts.ui(.sansMedium, 12)
        replyLabel.textColor = Palette.secondary
        replyLabel.numberOfLines = 1

        mentionsLabel.font = Fonts.ui(.monoMedium, 11.5)
        mentionsLabel.textColor = Palette.accent
        mentionsLabel.numberOfLines = 0

        bodyLabel.font = Fonts.ui(.sans, 15)
        bodyLabel.textColor = Palette.text
        bodyLabel.numberOfLines = 0

        let stack = UIStackView(arrangedSubviews: [header, replyLabel, mentionsLabel, bodyLabel])
        stack.axis = .vertical
        stack.spacing = 5
        stack.translatesAutoresizingMaskIntoConstraints = false
        card.addSubview(stack)

        NSLayoutConstraint.activate([
            card.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4),
            card.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            card.leadingAnchor.constraint(equalTo: contentView.leadingAnchor, constant: 14),
            card.trailingAnchor.constraint(equalTo: contentView.trailingAnchor, constant: -14),
            stack.topAnchor.constraint(equalTo: card.topAnchor, constant: 10),
            stack.bottomAnchor.constraint(equalTo: card.bottomAnchor, constant: -11),
            stack.leadingAnchor.constraint(equalTo: card.leadingAnchor, constant: 12),
            stack.trailingAnchor.constraint(equalTo: card.trailingAnchor, constant: -12),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(comment: SessionComment, authorName: String, isOwn: Bool, canModify: Bool, replyPreview: String?) {
        authorLabel.text = authorName
        authorLabel.textColor = isOwn ? Palette.accent : Palette.text
        var meta = MultiplayerFormat.timestampLabel(ms: comment.createdAt)
        if comment.editedAt != nil, comment.deletedAt == nil {
            meta += " · edited"
        }
        timeLabel.text = meta

        if let replyId = comment.replyToMessageId, !replyId.isEmpty {
            let preview = replyPreview?.trimmingCharacters(in: .whitespacesAndNewlines)
            let label = (preview?.isEmpty == false ? preview : nil) ?? "msg \(replyId.prefix(8))"
            replyLabel.text = "↩ Replying to \(label)"
            replyLabel.isHidden = false
        } else {
            replyLabel.isHidden = true
        }

        if comment.deletedAt == nil, !comment.mentions.isEmpty {
            mentionsLabel.text = comment.mentions.map { $0.hasPrefix("@") ? $0 : "@\($0)" }.joined(separator: " ")
            mentionsLabel.isHidden = false
        } else {
            mentionsLabel.isHidden = true
        }

        if comment.deletedAt != nil {
            bodyLabel.text = "Note deleted"
            bodyLabel.font = Fonts.ui(.sansItalic, 14)
            bodyLabel.textColor = Palette.tertiary
            actionsButton.isHidden = true
            actionsButton.menu = nil
        } else {
            bodyLabel.text = comment.body
            bodyLabel.font = Fonts.ui(.sans, 15)
            bodyLabel.textColor = Palette.text
            if canModify {
                actionsButton.isHidden = false
                actionsButton.menu = UIMenu(children: [
                    UIAction(title: "Edit…", image: UIImage(systemName: "pencil")) { [weak self] _ in self?.onEdit?() },
                    UIAction(title: "Delete", image: UIImage(systemName: "trash"), attributes: .destructive) { [weak self] _ in self?.onDelete?() },
                ])
            } else {
                actionsButton.isHidden = true
                actionsButton.menu = nil
            }
        }
        accessibilityIdentifier = "team-note-\(comment.id)"
    }
}
