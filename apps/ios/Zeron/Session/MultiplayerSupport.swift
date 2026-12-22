import UIKit

extension OrgPolicies {
    static let defaultPolicies = OrgPolicies(
        allowWholeOrgShare: true,
        allowLocalHostDrivers: true,
        allowLocalVaultLeases: false,
        defaultLocalApprovalOwnerOnly: true,
        orgCloudEnabled: false,
        orgCloudMemberMonthlyCreditCap: nil
    )
}

extension OrgFeatures {
    static let defaultFeatures = OrgFeatures(
        multiplayer: true,
        driving: true,
        orgCloud: true,
        orgCatalog: true
    )
}

enum MultiplayerFormat {
    static func roleLabel(_ role: ShareRole) -> String {
        switch role {
        case .owner: "Owner"
        case .driver: "Driver"
        case .viewer: "Viewer"
        case .unknown: "Member"
        }
    }

    static func roleTint(_ role: ShareRole) -> UIColor {
        switch role {
        case .owner: Palette.accent
        case .driver: Palette.success
        case .viewer: Palette.secondary
        case .unknown: Palette.tertiary
        }
    }

    static func hostKindLabel(_ kind: SessionHostKind) -> String {
        switch kind {
        case .local: "Local"
        case .personalCloud: "Cloud"
        case .orgCloud: "Org Cloud"
        case .unknown: "Remote"
        }
    }

    static func hostKindSymbol(_ kind: SessionHostKind) -> String {
        switch kind {
        case .local: "desktopcomputer"
        case .personalCloud: "cloud"
        case .orgCloud: "building.2"
        case .unknown: "network"
        }
    }

    static func hostKindTint(_ kind: SessionHostKind) -> UIColor {
        switch kind {
        case .local: Palette.secondary
        case .personalCloud, .orgCloud: Palette.accent
        case .unknown: Palette.secondary
        }
    }

    static func presenceStateLabel(_ state: PresenceState) -> String {
        switch state {
        case .viewing: "viewing"
        case .typing: "typing"
        case .commenting: "commenting"
        case .left: "left"
        case .unknown: "active"
        }
    }

    static func presenceColor(_ state: PresenceState) -> UIColor {
        switch state {
        case .typing: Palette.accent
        case .commenting: Palette.success
        case .viewing, .unknown: StatusTone.done
        case .left: Palette.tertiary
        }
    }

    static func userLabel(
        _ userId: String,
        currentUserId: String?,
        ownerUserId: String? = nil,
        ownerName: String? = nil
    ) -> String {
        if let currentUserId, !currentUserId.isEmpty, userId == currentUserId {
            return "You"
        }
        if let ownerUserId, userId == ownerUserId,
           let trimmed = ownerName?.trimmingCharacters(in: .whitespacesAndNewlines),
           !trimmed.isEmpty {
            return trimmed
        }
        let cleaned = userId.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return "Teammate" }
        if cleaned.contains("@"), let local = cleaned.split(separator: "@").first {
            return formatHandle(String(local))
        }
        var stem = cleaned
        for prefix in ["user-", "user_"] where stem.hasPrefix(prefix) {
            stem = String(stem.dropFirst(prefix.count))
            break
        }
        return formatHandle(stem)
    }

    private static func formatHandle(_ raw: String) -> String {
        let parts = raw.split(whereSeparator: { $0 == "-" || $0 == "_" || $0 == "." })
        guard !parts.isEmpty else { return raw }
        return parts.map { part in
            let s = String(part)
            guard let first = s.first else { return s }
            return first.uppercased() + s.dropFirst()
        }.joined(separator: " ")
    }

    static func compactRelativeTime(ms: Int64, now: Date = Date()) -> String {
        guard ms > 0 else { return "" }
        let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        let delta = max(0, now.timeIntervalSince(date))
        if delta < 60 { return "now" }
        if delta < 3600 { return "\(Int(delta / 60))m" }
        if delta < 86_400 { return "\(Int(delta / 3600))h" }
        if delta < 604_800 { return "\(Int(delta / 86_400))d" }
        let f = DateFormatter()
        f.setLocalizedDateFormatFromTemplate("MMM d")
        return f.string(from: date)
    }

    static func timestampLabel(ms: Int64, now: Date = Date()) -> String {
        guard ms > 0 else { return "" }
        let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000)
        let delta = max(0, now.timeIntervalSince(date))
        if delta < 60 { return "Just now" }
        if delta < 3600 { return "\(Int(delta / 60))m ago" }
        if delta < 86_400 { return "\(Int(delta / 3600))h ago" }
        let f = DateFormatter()
        f.dateStyle = .short
        f.timeStyle = .short
        return f.string(from: date)
    }

    static func feedStateDescription(_ state: SubscriptionState) -> (text: String, kind: StatusGlyph.Kind, color: UIColor)? {
        switch state {
        case .loading: ("Syncing…", .spinner, Palette.secondary)
        case .disconnected: ("Offline", .dot(Palette.warning), Palette.warning)
        case .failed: ("Sync error", .dot(Palette.danger), Palette.danger)
        case .ready, .unknown: nil
        }
    }

    static func notesFeedStateDescription(_ state: SubscriptionState) -> (text: String, kind: StatusGlyph.Kind, color: UIColor)? {
        switch state {
        case .loading: ("Loading team notes…", .spinner, Palette.secondary)
        case .disconnected: ("Disconnected — notes will sync when reconnected", .dot(Palette.warning), Palette.warning)
        case .failed: ("Couldn't load team notes", .dot(Palette.danger), Palette.danger)
        case .ready, .unknown: nil
        }
    }

    static func deleteConfirmationMessage(title: String, isCloud: Bool, isShared: Bool) -> String {
        var parts: [String] = []
        if isCloud {
            parts.append("\u{201C}\(title)\u{201D} and its Cloud machine will be permanently deleted, with anything not pushed from it.")
        } else {
            parts.append("\u{201C}\(title)\u{201D} will be permanently deleted.")
        }
        if isShared {
            parts.append("Teammates will lose access and Team Notes will be removed.")
        }
        parts.append("This can\u{2019}t be undone.")
        return parts.joined(separator: " ")
    }

    static func controlGrantExpireReasonLabel(_ reason: String?) -> String {
        switch reason {
        case "turn_consumed":
            "Control ended — granted turn completed"
        case "time_elapsed":
            "Control ended — grant timed out"
        case "share_frozen":
            "Control ended — this shared chat is frozen"
        case "share_archived":
            "Control ended — this shared chat was archived"
        case "share_deleted":
            "Control ended — this shared chat was deleted"
        case "role_changed":
            "Control ended — share role changed"
        case "membership_revoked":
            "Control ended — access was removed"
        case "policy_denied":
            "Control ended — blocked by organization policy"
        case "host_incompatible":
            "Control ended — host needs an update"
        case "superseded":
            "Control ended — replaced by a newer grant"
        default:
            "Control grant expired"
        }
    }
}

enum MultiplayerBannerState: Equatable {
    case none
    case deleted
    case accessRevoked
    case archivedReadOnly
    case frozen(canFork: Bool)
    case viewerReadOnly

    static func resolve(
        shareRole: ShareRole,
        isReadOnly: Bool,
        isFrozen: Bool,
        isArchived: Bool,
        shareRemovalReason: String?,
        canFork: Bool
    ) -> MultiplayerBannerState {
        if let reason = shareRemovalReason?.trimmingCharacters(in: .whitespacesAndNewlines), !reason.isEmpty {
            return reason == "chat_deleted" ? .deleted : .accessRevoked
        }
        if isArchived && shareRole != .owner {
            return .archivedReadOnly
        }
        if isFrozen {
            return .frozen(canFork: canFork)
        }
        if isReadOnly {
            return .viewerReadOnly
        }
        return .none
    }

    var isLocked: Bool { self != .none }
    var isRemoved: Bool { self == .deleted || self == .accessRevoked }

    var bannerText: String? {
        switch self {
        case .none: nil
        case .deleted: "This shared chat was deleted"
        case .accessRevoked: "Access removed"
        case .archivedReadOnly: "This shared chat is archived — read-only."
        case let .frozen(canFork):
            canFork
                ? "Frozen shared session — read-only. Fork to continue working."
                : "Frozen shared session — read-only."
        case .viewerReadOnly: "Viewer — read-only"
        }
    }

    var composerPlaceholder: String? {
        switch self {
        case .none: nil
        case .deleted: "This shared chat was deleted"
        case .accessRevoked: "Access removed"
        case .archivedReadOnly: "This shared chat is archived"
        case .frozen: "Frozen shared session — read-only"
        case .viewerReadOnly: "Viewer — read-only"
        }
    }

    var teamNotesReadOnlyReason: String? {
        switch self {
        case .deleted: "This shared chat was deleted. Team Notes are read-only."
        case .accessRevoked: "Access removed. Team Notes are read-only."
        case .archivedReadOnly: "This shared chat is archived. Team Notes are read-only."
        case .none, .frozen, .viewerReadOnly: nil
        }
    }
}

final class BadgePillView: UIView {
    private let stack = UIStackView()
    private let icon = UIImageView()
    private let label = UILabel()

    override init(frame: CGRect) {
        super.init(frame: frame)
        layer.cornerCurve = .continuous
        isUserInteractionEnabled = false
        icon.contentMode = .scaleAspectFit
        stack.axis = .horizontal
        stack.alignment = .center
        stack.spacing = 4
        stack.translatesAutoresizingMaskIntoConstraints = false
        stack.addArrangedSubview(icon)
        stack.addArrangedSubview(label)
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: 2.5),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -2.5),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: 7),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -7),
        ])
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(text: String, symbol: String? = nil, tint: UIColor, fillAlpha: CGFloat = 0.11, fontSize: CGFloat = 11) {
        backgroundColor = tint.withAlphaComponent(fillAlpha)
        label.text = text
        label.font = Fonts.ui(.sansSemibold, fontSize)
        label.textColor = tint.withAlphaComponent(0.92)
        if let symbol {
            icon.image = UIImage(systemName: symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: max(9, fontSize - 1), weight: .semibold))
            icon.tintColor = tint.withAlphaComponent(0.92)
            icon.isHidden = false
        } else {
            icon.image = nil
            icon.isHidden = true
        }
        invalidateIntrinsicContentSize()
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        layer.cornerRadius = bounds.height / 2
    }
}

final class PresenceHeaderBar: UIView {
    var onTapNotes: (() -> Void)?

    private let scroll = FadingScrollView()
    private let stack = UIStackView()

    override init(frame: CGRect) {
        super.init(frame: frame)
        scroll.showsHorizontalScrollIndicator = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        stack.axis = .horizontal
        stack.spacing = 6
        stack.alignment = .center
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: topAnchor),
            scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            heightAnchor.constraint(equalToConstant: 30),
            stack.topAnchor.constraint(equalTo: scroll.contentLayoutGuide.topAnchor),
            stack.bottomAnchor.constraint(equalTo: scroll.contentLayoutGuide.bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor),
            stack.heightAnchor.constraint(equalTo: scroll.frameLayoutGuide.heightAnchor),
        ])
        accessibilityIdentifier = "presence-header"
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(
        members: [PresenceMember],
        currentUserId: String?,
        ownerUserId: String?,
        ownerName: String?
    ) {
        stack.arrangedSubviews.forEach { $0.removeFromSuperview() }
        let active = members.filter { $0.state != .left }
        for member in active {
            let pill = makeMemberPill(member, currentUserId: currentUserId, ownerUserId: ownerUserId, ownerName: ownerName)
            stack.addArrangedSubview(pill)
        }
    }

    private func makeMemberPill(
        _ member: PresenceMember,
        currentUserId: String?,
        ownerUserId: String?,
        ownerName: String?
    ) -> UIView {
        let glass = Glass.surface(interactive: true)
        let dot = UIView()
        dot.backgroundColor = MultiplayerFormat.presenceColor(member.state)
        dot.layer.cornerRadius = 3.5
        dot.translatesAutoresizingMaskIntoConstraints = false

        let name = MultiplayerFormat.userLabel(
            member.userId,
            currentUserId: currentUserId,
            ownerUserId: ownerUserId,
            ownerName: ownerName
        )
        let stateWord = MultiplayerFormat.presenceStateLabel(member.state)
        let roleSuffix = member.role.map { " · \(MultiplayerFormat.roleLabel($0))" } ?? ""
        let label = UILabel()
        label.font = Fonts.ui(.sansMedium, 12)
        label.textColor = Palette.text
        label.text = "\(name) · \(stateWord)\(roleSuffix)"

        let row = UIStackView(arrangedSubviews: [dot, label])
        row.axis = .horizontal
        row.spacing = 6
        row.alignment = .center
        row.translatesAutoresizingMaskIntoConstraints = false
        glass.contentView.addSubview(row)
        NSLayoutConstraint.activate([
            glass.heightAnchor.constraint(equalToConstant: 28),
            dot.widthAnchor.constraint(equalToConstant: 7),
            dot.heightAnchor.constraint(equalToConstant: 7),
            row.leadingAnchor.constraint(equalTo: glass.contentView.leadingAnchor, constant: 10),
            row.trailingAnchor.constraint(equalTo: glass.contentView.trailingAnchor, constant: -10),
            row.centerYAnchor.constraint(equalTo: glass.contentView.centerYAnchor),
        ])
        glass.isAccessibilityElement = true
        glass.accessibilityLabel = "\(name), \(stateWord)\(member.role.map { ", \(MultiplayerFormat.roleLabel($0))" } ?? "")"
        glass.addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(handleTap)))
        return glass
    }

    @objc private func handleTap() {
        onTapNotes?()
    }
}

final class ReadOnlyBannerView: UIView {
    var onFork: (() -> Void)?
    var onOpenNotes: (() -> Void)?

    private let glass = Glass.surface(radius: 16)
    private let icon = UIImageView()
    private let label = UILabel()
    private let notesButton = UIButton(type: .system)
    private let forkButton = UIButton(type: .system)

    override init(frame: CGRect) {
        super.init(frame: frame)
        glass.translatesAutoresizingMaskIntoConstraints = false
        addSubview(glass)

        icon.contentMode = .scaleAspectFit
        icon.translatesAutoresizingMaskIntoConstraints = false
        icon.setContentHuggingPriority(.required, for: .horizontal)

        label.font = Fonts.ui(.sansMedium, 13)
        label.textColor = Palette.text
        label.numberOfLines = 2
        label.setContentHuggingPriority(UILayoutPriority(1), for: .horizontal)
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)

        var notesCfg = UIButton.Configuration.filled()
        notesCfg.title = "Notes"
        notesCfg.baseBackgroundColor = Palette.controlFill
        notesCfg.baseForegroundColor = Palette.text
        notesCfg.cornerStyle = .capsule
        notesCfg.contentInsets = NSDirectionalEdgeInsets(top: 5, leading: 10, bottom: 5, trailing: 10)
        notesCfg.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
            var a = a
            a.font = Fonts.ui(.sansSemibold, 12)
            return a
        }
        notesButton.configuration = notesCfg
        notesButton.accessibilityIdentifier = "readonly-banner-notes"
        notesButton.setContentHuggingPriority(.required, for: .horizontal)
        notesButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        notesButton.addAction(UIAction { [weak self] _ in self?.onOpenNotes?() }, for: .touchUpInside)

        var forkCfg = UIButton.Configuration.filled()
        forkCfg.title = "Fork"
        forkCfg.baseBackgroundColor = Palette.accent
        forkCfg.baseForegroundColor = .white
        forkCfg.cornerStyle = .capsule
        forkCfg.contentInsets = NSDirectionalEdgeInsets(top: 5, leading: 11, bottom: 5, trailing: 11)
        forkCfg.titleTextAttributesTransformer = UIConfigurationTextAttributesTransformer { a in
            var a = a
            a.font = Fonts.ui(.sansSemibold, 12)
            return a
        }
        forkButton.configuration = forkCfg
        forkButton.accessibilityIdentifier = "readonly-banner-fork"
        forkButton.setContentHuggingPriority(.required, for: .horizontal)
        forkButton.setContentCompressionResistancePriority(.required, for: .horizontal)
        forkButton.addAction(UIAction { [weak self] _ in self?.onFork?() }, for: .touchUpInside)

        let row = UIStackView(arrangedSubviews: [icon, label, notesButton, forkButton])
        row.axis = .horizontal
        row.alignment = .center
        row.spacing = 8
        row.translatesAutoresizingMaskIntoConstraints = false
        glass.contentView.addSubview(row)

        NSLayoutConstraint.activate([
            glass.topAnchor.constraint(equalTo: topAnchor),
            glass.bottomAnchor.constraint(equalTo: bottomAnchor),
            glass.leadingAnchor.constraint(equalTo: leadingAnchor),
            glass.trailingAnchor.constraint(equalTo: trailingAnchor),
            icon.widthAnchor.constraint(equalToConstant: 15),
            icon.heightAnchor.constraint(equalToConstant: 15),
            row.topAnchor.constraint(equalTo: glass.contentView.topAnchor, constant: 8),
            row.bottomAnchor.constraint(equalTo: glass.contentView.bottomAnchor, constant: -8),
            row.leadingAnchor.constraint(equalTo: glass.contentView.leadingAnchor, constant: 12),
            row.trailingAnchor.constraint(equalTo: glass.contentView.trailingAnchor, constant: -8),
        ])
        accessibilityIdentifier = "readonly-banner"
    }

    required init?(coder: NSCoder) { fatalError() }

    func configure(state: MultiplayerBannerState, canFork: Bool = true) {
        switch state {
        case .none:
            isHidden = true
            return
        case .deleted:
            icon.image = UIImage(systemName: "trash.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
            icon.tintColor = Palette.danger
            label.text = state.bannerText
            notesButton.isHidden = true
            forkButton.isHidden = true
        case .accessRevoked:
            icon.image = UIImage(systemName: "hand.raised.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
            icon.tintColor = Palette.warning
            label.text = state.bannerText
            notesButton.isHidden = true
            forkButton.isHidden = true
        case .archivedReadOnly:
            icon.image = UIImage(systemName: "archivebox.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
            icon.tintColor = Palette.secondary
            label.text = state.bannerText
            notesButton.isHidden = true
            forkButton.isHidden = !canFork
        case let .frozen(allowFork):
            icon.image = UIImage(systemName: "snowflake", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
            icon.tintColor = Palette.warning
            label.text = state.bannerText
            notesButton.isHidden = false
            forkButton.isHidden = !(allowFork && canFork)
        case .viewerReadOnly:
            icon.image = UIImage(systemName: "lock.fill", withConfiguration: UIImage.SymbolConfiguration(pointSize: 13, weight: .semibold))
            icon.tintColor = Palette.secondary
            label.text = state.bannerText
            notesButton.isHidden = false
            forkButton.isHidden = !canFork
        }
        isHidden = false
    }
}

