import UIKit

struct SessionRowVM: Hashable {
    enum Status: Hashable {
        case idle
        case completed
        case working
        case awaiting
        case errored
        case woke
    }

    enum PR: Hashable {
        case open, draft, merged, closed
    }

    struct SharedMeta: Hashable {
        var ownerUserId: String
        var ownerName: String?
        var hostDeviceName: String?
        var hostKind: SessionHostKind
        var role: ShareRole
        var orgRole: OrgShareRole
        var frozen: Bool
        var readOnly: Bool
        var archived: Bool = false
        var memberCount: UInt32
        var ownerDrivenReason: String? = nil
    }

    let id: String
    var title: String
    var projectName: String
    var hasProject: Bool
    var colorIndex: Int
    var harness: String?
    var branch: String?
    var pr: PR?
    var prNumber: UInt64?
    var status: Status
    var timeLabel: String
    var unseen: Bool
    var pinned: Bool
    var sendFailed: Bool
    var waiting = false
    var canStopWaiting = false
    var waitingOn: String?
    var waitingMore = 0
    var sleepUntil: Date?
    var wokeAt: Date?
    var lastActivity = Date(timeIntervalSince1970: 0)
    var shared: SharedMeta? = nil

    var isWorkingOrWaiting: Bool {
        status == .working || waiting
    }
}

struct FolderRowVM: Hashable {
    let id: String
    var name: String
    var count: Int
    var symbol: String
}

final class SessionCell: UICollectionViewListCell {
    static var height: CGFloat { (62 * TypeScale.factor).rounded() }
    static var sharedHeight: CGFloat { (84 * TypeScale.factor).rounded() }

    private let harness = UIImageView()
    private let title = FadingLabel()
    private let meta = FadingLabel()
    private let time = UILabel()
    private let status = StatusGlyph()
    private let prBadge = PRBadgeView()
    private let more = UILabel()
    private let badgeStrip = UIStackView()
    private let roleBadge = BadgePillView()
    private let hostBadge = BadgePillView()
    private let frozenBadge = BadgePillView()
    private let readOnlyBadge = BadgePillView()
    private var vm: SessionRowVM?
    private var currentUserId: String?
    var isCurrent = false { didSet { if isCurrent != oldValue { setNeedsUpdateConfiguration() } } }

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.text
        time.textAlignment = .right
        harness.contentMode = .scaleAspectFit
        harness.tintColor = Palette.text
        more.textAlignment = .right
        badgeStrip.axis = .horizontal
        badgeStrip.spacing = 5
        badgeStrip.alignment = .center
        badgeStrip.isHidden = true
        for pill in [roleBadge, hostBadge, frozenBadge, readOnlyBadge] {
            pill.setContentHuggingPriority(.required, for: .horizontal)
            pill.setContentCompressionResistancePriority(.required, for: .horizontal)
            badgeStrip.addArrangedSubview(pill)
        }
        let spacer = UIView()
        spacer.setContentHuggingPriority(UILayoutPriority(1), for: .horizontal)
        badgeStrip.addArrangedSubview(spacer)
        for v in [harness, title, meta, time, status, prBadge, more, badgeStrip] as [UIView] { contentView.addSubview(v) }
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: SessionCell, _) in
            if let vm = cell.vm { cell.configure(vm, currentUserId: cell.currentUserId) }
        }
    }

    required init?(coder: NSCoder) { fatalError() }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : isCurrent ? Palette.rowActive : .clear
        bg.cornerRadius = 16
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = vm?.shared != nil ? Self.sharedHeight : Self.height
        return attrs
    }

    static func corner(_ vm: SessionRowVM) -> (word: String, color: UIColor, glyph: StatusGlyph.Kind)? {
        if vm.sendFailed { return ("Failed", Palette.danger, .dot(Palette.danger)) }
        switch vm.status {
        case .working: return ("Working", StatusTone.working, .spinner)
        case .awaiting: return ("Input", StatusTone.input, .dot(StatusTone.input))
        case .errored: return ("Failed", StatusTone.failed, .dot(StatusTone.failed))
        case .completed: return vm.unseen ? ("Done", StatusTone.done, .check(StatusTone.done)) : nil
        case .woke: return ("Woke", StatusTone.input, .symbol("alarm", StatusTone.input))
        case .idle: return nil
        }
    }

    func configure(_ vm: SessionRowVM, currentUserId: String? = nil) {
        self.vm = vm
        self.currentUserId = currentUserId
        if let harnessName = vm.harness {
            harness.image = BrandMarks.image(for: harnessName, side: Self.markSide)
            harness.tintColor = Palette.text
        } else if let shared = vm.shared {
            harness.image = UIImage(
                systemName: MultiplayerFormat.hostKindSymbol(shared.hostKind),
                withConfiguration: UIImage.SymbolConfiguration(pointSize: 15, weight: .medium)
            )
            harness.tintColor = MultiplayerFormat.hostKindTint(shared.hostKind)
        } else {
            harness.image = BrandMarks.image(for: "claude-code", side: Self.markSide)
            harness.tintColor = Palette.text
        }
        title.text = vm.title
        title.font = Fonts.ui(vm.unseen ? .sansSemibold : .sansMedium, TypeScale.size(16.5))
        title.textColor = vm.unseen || vm.status != .idle ? Palette.text : Palette.text.withAlphaComponent(0.88)
        let metaFont = Fonts.ui(.sans, TypeScale.size(13.5))
        let tileSide = (14 * TypeScale.factor).rounded()
        let tile = NSTextAttachment(image: ProjectTile.image(name: vm.hasProject ? vm.projectName : "Home", colorIndex: vm.colorIndex, side: tileSide))
        tile.bounds = CGRect(x: 0, y: (metaFont.xHeight - tileSide) / 2, width: tileSide, height: tileSide)
        let metaText = NSMutableAttributedString(attachment: tile)
        if let waitingOn = vm.waitingOn {
            metaText.append(NSAttributedString(string: "  Waiting on " + waitingOn, attributes: [.font: metaFont, .foregroundColor: Palette.secondary]))
        } else if let shared = vm.shared, shared.role != .owner {
            let owner = MultiplayerFormat.userLabel(
                shared.ownerUserId,
                currentUserId: currentUserId,
                ownerUserId: shared.ownerUserId,
                ownerName: shared.ownerName
            )
            metaText.append(NSAttributedString(string: "  \(owner) · \(vm.projectName)", attributes: [.font: metaFont, .foregroundColor: Palette.secondary]))
        } else {
            metaText.append(NSAttributedString(string: "  " + vm.projectName, attributes: [.font: metaFont, .foregroundColor: Palette.secondary]))
        }
        if vm.waitingOn == nil, let b = vm.branch, !b.isEmpty, let icon = BranchIcon.image?.withTintColor(Palette.subline, renderingMode: .alwaysOriginal) {
            let font = Fonts.ui(.sans, TypeScale.size(12.5))
            let side = (12 * TypeScale.factor).rounded()
            let attach = NSTextAttachment(image: icon)
            attach.bounds = CGRect(x: 0, y: (font.capHeight - side) / 2, width: side, height: side)
            if metaText.length > 0 { metaText.append(NSAttributedString(string: "   ")) }
            metaText.append(NSAttributedString(attachment: attach))
            metaText.append(NSAttributedString(string: " " + b, attributes: [.font: font, .foregroundColor: Palette.subline]))
        }
        meta.attributedText = metaText
        if let shared = vm.shared {
            badgeStrip.isHidden = false
            let pillSize = TypeScale.size(10.5)
            let isOwnerDrivenGuest = shared.role != .owner
                && MultiplayerFormat.normalizedOwnerDrivenReason(shared.ownerDrivenReason) != nil
            if shared.role == .owner {
                let text = shared.memberCount > 1 ? "Shared · \(shared.memberCount)" : "Shared"
                roleBadge.configure(text: text, symbol: "person.2.fill", tint: Palette.accent, fontSize: pillSize)
            } else {
                let roleTint = isOwnerDrivenGuest ? Palette.secondary : MultiplayerFormat.roleTint(shared.role)
                roleBadge.configure(text: MultiplayerFormat.roleLabel(shared.role), tint: roleTint, fontSize: pillSize)
            }
            hostBadge.configure(text: MultiplayerFormat.hostKindLabel(shared.hostKind), symbol: MultiplayerFormat.hostKindSymbol(shared.hostKind), tint: MultiplayerFormat.hostKindTint(shared.hostKind), fontSize: pillSize)
            frozenBadge.isHidden = !shared.frozen
            if shared.frozen {
                frozenBadge.configure(text: "Frozen", symbol: "snowflake", tint: Palette.warning, fontSize: pillSize)
            }
            if isOwnerDrivenGuest {
                readOnlyBadge.isHidden = false
                readOnlyBadge.configure(text: "Owner-driven", symbol: "lock.fill", tint: Palette.warning, fontSize: pillSize)
            } else {
                let showReadOnly = shared.readOnly && shared.role != .owner
                readOnlyBadge.isHidden = !showReadOnly
                if showReadOnly {
                    readOnlyBadge.configure(text: "Read-only", symbol: "lock.fill", tint: Palette.secondary, fontSize: pillSize)
                }
            }
        } else {
            badgeStrip.isHidden = true
        }
        if let pr = vm.pr, let n = vm.prNumber {
            prBadge.isHidden = false
            prBadge.configure(number: n, state: pr, size: TypeScale.size(11))
        } else {
            prBadge.isHidden = true
        }
        more.isHidden = vm.waitingOn == nil || vm.waitingMore == 0 || !prBadge.isHidden
        more.text = "+\(vm.waitingMore) more"
        more.font = Fonts.ui(.sansMedium, TypeScale.size(12.5))
        more.textColor = StatusTone.time
        let corner = Self.corner(vm)
        if let corner {
            time.text = corner.word
            time.textColor = corner.color
            time.font = Fonts.ui(.sansMedium, TypeScale.size(13))
            status.kind = corner.glyph
            status.isHidden = false
        } else {
            time.text = vm.timeLabel
            time.textColor = StatusTone.time
            time.font = Fonts.ui(.sansMedium, TypeScale.size(13))
            status.kind = .none
            status.isHidden = true
        }
        var a11yParts: [String?] = [vm.title, vm.projectName, corner?.word, prBadge.isHidden ? nil : prBadge.accessibilityLabel]
        if let shared = vm.shared {
            if shared.role == .owner {
                a11yParts += ["Shared", MultiplayerFormat.hostKindLabel(shared.hostKind), shared.frozen ? "Frozen" : nil]
            } else {
                let owner = MultiplayerFormat.userLabel(shared.ownerUserId, currentUserId: currentUserId, ownerUserId: shared.ownerUserId, ownerName: shared.ownerName)
                let ownerDriven = MultiplayerFormat.normalizedOwnerDrivenReason(shared.ownerDrivenReason) != nil
                a11yParts += [owner, MultiplayerFormat.roleLabel(shared.role), MultiplayerFormat.hostKindLabel(shared.hostKind), shared.frozen ? "Frozen" : nil, ownerDriven ? "Owner-driven" : (shared.readOnly ? "Read-only" : nil)]
            }
        }
        accessibilityLabel = a11yParts.compactMap { $0 }.joined(separator: ", ")
        accessibilityIdentifier = "session-\(vm.id)"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let left: CGFloat = 20
        let right: CGFloat = 20
        let k = TypeScale.factor
        let titleY = (10 * k).rounded()
        let titleH = (22 * k).rounded()
        let metaY = (35 * k).rounded()
        let metaH = (18 * k).rounded()
        let badgeY = (56 * k).rounded()
        let badgeH = (20 * k).rounded()
        let mark = Self.markSide
        let titleFont = title.font ?? Fonts.ui(.sansMedium, TypeScale.size(16.5))
        let baseline = titleY + (titleH - titleFont.lineHeight) / 2 + titleFont.ascender
        harness.frame = CGRect(x: left, y: (baseline - titleFont.xHeight / 2 - mark / 2).rounded(), width: mark, height: mark)
        let textX = left + mark + 14
        let tw = ceil(time.sizeThatFits(CGSize(width: 140, height: 40)).width)
        time.frame = CGRect(x: b.width - right - tw, y: titleY, width: tw, height: titleH)
        var trailing = time.frame.minX - 10
        if !status.isHidden {
            status.frame = CGRect(x: time.frame.minX - 5 - 12, y: titleY + titleH / 2 - 6, width: 12, height: 12)
            trailing = status.frame.minX - 10
        }
        title.frame = CGRect(x: textX, y: titleY, width: max(0, trailing - textX), height: titleH)
        let x = textX
        var metaRight = b.width - right
        if !prBadge.isHidden {
            let size = prBadge.intrinsicContentSize
            prBadge.frame = CGRect(x: b.width - right - size.width, y: metaY + (metaH - size.height) / 2, width: size.width, height: size.height)
            metaRight = prBadge.frame.minX - 10
        } else if !more.isHidden {
            let w = ceil(more.sizeThatFits(CGSize(width: 120, height: metaH)).width)
            more.frame = CGRect(x: b.width - right - w, y: metaY, width: w, height: metaH)
            metaRight = more.frame.minX - 10
        }
        meta.frame = CGRect(x: x, y: metaY, width: max(0, metaRight - x), height: metaH)
        if !badgeStrip.isHidden {
            badgeStrip.frame = CGRect(x: x, y: badgeY, width: max(0, b.width - right - x), height: badgeH)
        } else {
            badgeStrip.frame = .zero
        }
    }

    static let markSide: CGFloat = 20
}

final class FolderCell: UICollectionViewListCell {
    static var height: CGFloat { (46 * TypeScale.factor).rounded() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    func configure(_ vm: FolderRowVM) {
        var c = UIListContentConfiguration.cell()
        c.image = UIImage(systemName: vm.symbol, withConfiguration: UIImage.SymbolConfiguration(pointSize: 16, weight: .regular))
        c.imageProperties.tintColor = Palette.secondary
        c.imageToTextPadding = 18
        let text = NSMutableAttributedString(string: vm.name, attributes: [.font: Fonts.ui(.sansMedium, TypeScale.size(17)), .foregroundColor: Palette.secondary])
        text.append(NSAttributedString(string: "  \(vm.count)", attributes: [.font: Fonts.ui(.sans, TypeScale.size(17)), .foregroundColor: Palette.tertiary]))
        c.attributedText = text
        c.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 0, leading: 20, bottom: 0, trailing: 20)
        contentConfiguration = c
        var bg = UIBackgroundConfiguration.listCell()
        bg.backgroundColor = .clear
        backgroundConfiguration = bg
        accessories = [.disclosureIndicator(options: .init(tintColor: Palette.tertiary))]
        accessibilityIdentifier = "folder-\(vm.id)"
    }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted || state.isSelected ? Palette.controlFill : .clear
        bg.cornerRadius = 16
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 1, leading: 8, bottom: 1, trailing: 8)
        backgroundConfiguration = bg
    }
}

final class SectionHeaderCell: UICollectionViewListCell {
    struct State: Equatable {
        let id: String
        var title: String
        var count: Int
        var collapsed: Bool
        var live: StatusGlyph.Kind?
        var statusText: String? = nil
        var statusColor: UIColor? = nil
    }

    static var height: CGFloat { (40 * TypeScale.factor).rounded() }
    private let title = FadingLabel()
    private let count = UILabel()
    private let chevron = UIImageView(image: UIImage(systemName: "chevron.down", withConfiguration: UIImage.SymbolConfiguration(pointSize: 11, weight: .semibold)))
    private let live = StatusGlyph()
    private let statusLabel = UILabel()
    private var shownCollapsed: Bool?

    override init(frame: CGRect) {
        super.init(frame: frame)
        title.textColor = Palette.secondary
        count.textColor = Palette.tertiary
        chevron.tintColor = Palette.tertiary
        chevron.contentMode = .center
        statusLabel.textColor = Palette.tertiary
        for v in [title, count, chevron, live, statusLabel] as [UIView] { contentView.addSubview(v) }
        accessibilityTraits = .button
    }

    required init?(coder: NSCoder) { fatalError() }

    override func preferredLayoutAttributesFitting(_ attrs: UICollectionViewLayoutAttributes) -> UICollectionViewLayoutAttributes {
        attrs.size.height = Self.height
        return attrs
    }

    override func updateConfiguration(using state: UICellConfigurationState) {
        var bg = UIBackgroundConfiguration.listCell().updated(for: state)
        bg.backgroundColor = state.isHighlighted ? Palette.controlFill : .clear
        bg.cornerRadius = 12
        bg.backgroundInsets = NSDirectionalEdgeInsets(top: 2, leading: 8, bottom: 2, trailing: 8)
        backgroundConfiguration = bg
    }

    func configure(_ s: State) {
        title.font = Fonts.ui(.sansSemibold, TypeScale.size(13.5))
        count.font = Fonts.ui(.sansMedium, TypeScale.size(13.5))
        statusLabel.font = Fonts.ui(.sansMedium, TypeScale.size(12))
        title.text = s.title
        count.text = "\(s.count)"
        live.isHidden = s.live == nil
        if let kind = s.live { live.kind = kind }
        statusLabel.text = s.statusText
        statusLabel.textColor = s.statusColor ?? Palette.tertiary
        statusLabel.isHidden = s.statusText == nil
        let rotate = { self.chevron.transform = s.collapsed ? CGAffineTransform(rotationAngle: -.pi / 2) : .identity }
        if shownCollapsed != nil, shownCollapsed != s.collapsed, window != nil {
            UIView.animate(withDuration: 0.3, delay: 0, usingSpringWithDamping: 0.85, initialSpringVelocity: 0, animations: rotate)
        } else {
            rotate()
        }
        shownCollapsed = s.collapsed
        accessibilityIdentifier = "section-\(s.id)"
        accessibilityLabel = [s.title, "\(s.count)", s.statusText].compactMap { $0 }.joined(separator: ", ")
        accessibilityValue = s.collapsed ? "Collapsed" : "Expanded"
        setNeedsLayout()
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = contentView.bounds
        let h: CGFloat = 20
        let y = b.height - h - 6
        let tw = ceil(title.sizeThatFits(b.size).width)
        title.frame = CGRect(x: 20, y: y, width: min(tw, b.width - 120), height: h)
        let cw = ceil(count.sizeThatFits(b.size).width)
        count.frame = CGRect(x: title.frame.maxX + 7, y: y, width: cw, height: h)
        live.frame = CGRect(x: count.frame.maxX + 7, y: y + h / 2 - 6, width: 12, height: 12)
        chevron.frame = CGRect(x: b.width - 20 - 16, y: y, width: 16, height: h)
        if !statusLabel.isHidden {
            let startX = (live.isHidden ? count.frame.maxX : live.frame.maxX) + 6
            let maxW = max(0, chevron.frame.minX - 8 - startX)
            statusLabel.frame = CGRect(x: startX, y: y, width: maxW, height: h)
        } else {
            statusLabel.frame = .zero
        }
    }
}
