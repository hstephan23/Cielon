import XCTest
@testable import Zeron

final class MultiplayerLifecycleTests: XCTestCase {
    private func sharedItem(
        id: String,
        role: ShareRole = .viewer,
        frozen: Bool = false,
        readOnly: Bool = true,
        archived: Bool = false,
        memberCount: UInt32 = 2
    ) -> SharedChatItem {
        SharedChatItem(
            chatId: id,
            rootChatId: id,
            orgId: "org-1",
            title: "Chat \(id)",
            ownerUserId: "user-owner",
            ownerName: "Owner",
            ownerAvatar: nil,
            hostDeviceId: "dev-1",
            hostDeviceName: "MacBook",
            hostKind: .local,
            role: role,
            orgRole: .none,
            spaceId: "space-1",
            repoId: nil,
            githubRepo: "acme/app",
            branch: "main",
            status: "idle",
            frozen: frozen,
            readOnly: readOnly,
            localTerminalOptIn: false,
            localWriteOptIn: false,
            ownerOnlyApprovals: true,
            aclVersion: 1,
            lastActivityAt: 1_700_000_000_000,
            memberCount: memberCount,
            supportsControlGrants: true,
            archived: archived
        )
    }

    private func sessionRow(
        id: String,
        indicator: ChatIndicator = .idle,
        archived: Bool = false,
        isCloud: Bool = false
    ) -> SessionRow {
        SessionRow(
            id: id,
            revision: 1,
            title: "Session \(id)",
            hasTitle: true,
            preview: "Hello",
            project: ProjectRef(id: "p1", name: "App", colorIndex: 2),
            deviceId: "dev-1",
            deviceName: "MacBook",
            deviceOnline: true,
            isCloud: isCloud,
            harness: "claude-code",
            harnessLabel: "Claude",
            model: "claude-opus-4-6",
            modelLabel: "Opus",
            reasoning: nil,
            branch: "main",
            cwd: "/code/app",
            indicator: indicator,
            hostIndicator: indicator,
            workingSinceMs: nil,
            lastActivityMs: 1_700_000_000_000,
            timeLabel: "1h",
            createdAtMs: 1_699_999_000_000,
            unseen: false,
            archived: archived,
            pinned: false,
            sectionId: nil,
            pullRequest: nil,
            sendState: nil,
            parentChatId: nil,
            delegated: false,
            waitingOn: [],
            waitingSinceMs: nil,
            childAsks: false,
            roomGen: 1,
            sleepUntilMs: nil,
            wokeAtMs: nil,
            waitsOnProcess: false
        )
    }

    func testSharedSectionDeduplicatesOwnedAndExcludesArchived() {
        let items = [
            sharedItem(id: "owned-share", role: .owner, readOnly: false),
            sharedItem(id: "local-dup", role: .driver, readOnly: false),
            sharedItem(id: "archived-guest", role: .viewer, archived: true),
            sharedItem(id: "active-viewer", role: .viewer, readOnly: true),
            sharedItem(id: "active-driver", role: .driver, readOnly: false),
        ]
        let filtered = AppModel.activeSharedSectionItems(items, localChatIds: ["owned-share", "local-dup"])
        XCTAssertEqual(filtered.map(\.chatId), ["active-viewer", "active-driver"])
    }

    func testSharedSectionExcludesOwnerEvenBeforeLocalRowHydrates() {
        let items = [
            sharedItem(id: "owned-unhydrated", role: .owner, readOnly: false),
            sharedItem(id: "teammate-active", role: .viewer, readOnly: true),
        ]
        let filtered = AppModel.activeSharedSectionItems(items, localChatIds: [])
        XCTAssertEqual(filtered.map(\.chatId), ["teammate-active"])
    }

    func testArchivedRowCarriesSharedMetadata() {
        let archivedRow = sessionRow(id: "chat-arch", archived: true)
        let share = sharedItem(id: "chat-arch", role: .owner, readOnly: true, archived: true, memberCount: 3)
        let vm = AppModel.vm(archivedRow, shared: share)
        XCTAssertEqual(vm.shared?.role, .owner)
        XCTAssertEqual(vm.shared?.archived, true)
        XCTAssertEqual(vm.shared?.memberCount, 3)

        let unsharedVM = AppModel.vm(archivedRow)
        XCTAssertNil(unsharedVM.shared)
    }

    func testWorkingOrWaitingFlagsConsistentForArchiveDisabling() {
        let working = AppModel.vm(sessionRow(id: "w", indicator: .working))
        let waiting = AppModel.vm(sessionRow(id: "wt", indicator: .waiting))
        let idle = AppModel.vm(sessionRow(id: "i", indicator: .idle))
        let awaiting = AppModel.vm(sessionRow(id: "a", indicator: .awaitingInput))

        XCTAssertTrue(working.isWorkingOrWaiting)
        XCTAssertTrue(waiting.isWorkingOrWaiting)
        XCTAssertFalse(idle.isWorkingOrWaiting)
        XCTAssertFalse(awaiting.isWorkingOrWaiting)
    }

    func testDeleteConfirmationMessageWarnsForSharedAndCloud() {
        let localPrivate = MultiplayerFormat.deleteConfirmationMessage(title: "Fix", isCloud: false, isShared: false)
        XCTAssertTrue(localPrivate.contains("permanently deleted"))
        XCTAssertFalse(localPrivate.contains("Cloud machine"))
        XCTAssertFalse(localPrivate.contains("Teammates"))

        let localShared = MultiplayerFormat.deleteConfirmationMessage(title: "Fix", isCloud: false, isShared: true)
        XCTAssertTrue(localShared.contains("Teammates will lose access"))
        XCTAssertTrue(localShared.contains("Team Notes will be removed"))
        XCTAssertFalse(localShared.contains("Cloud machine"))

        let cloudPrivate = MultiplayerFormat.deleteConfirmationMessage(title: "Fix", isCloud: true, isShared: false)
        XCTAssertTrue(cloudPrivate.contains("Cloud machine"))
        XCTAssertFalse(cloudPrivate.contains("Teammates"))

        let cloudShared = MultiplayerFormat.deleteConfirmationMessage(title: "Fix", isCloud: true, isShared: true)
        XCTAssertTrue(cloudShared.contains("Cloud machine"))
        XCTAssertTrue(cloudShared.contains("Teammates will lose access"))
        XCTAssertTrue(cloudShared.contains("Team Notes will be removed"))
    }

    func testAutoArchiveSkipsActiveSharedChats() {
        let activeShared = AppModel.vm(
            sessionRow(id: "shared-active"),
            shared: sharedItem(id: "shared-active", role: .owner, frozen: false, readOnly: false, archived: false)
        )
        let frozenShared = AppModel.vm(
            sessionRow(id: "shared-frozen"),
            shared: sharedItem(id: "shared-frozen", role: .owner, frozen: true, readOnly: true, archived: false)
        )
        let plainIdle = AppModel.vm(sessionRow(id: "plain"))

        XCTAssertFalse(ActivityList.archivesWhenIdle(activeShared, open: false))
        XCTAssertFalse(ActivityList.archivesWhenIdle(plainIdle, open: false, hasActiveShare: true))
        XCTAssertTrue(ActivityList.archivesWhenIdle(frozenShared, open: false, hasActiveShare: false))
        XCTAssertTrue(ActivityList.archivesWhenIdle(plainIdle, open: false, hasActiveShare: false))
    }

    func testBannerStateHandlesDeletedRevokedArchivedAndRoles() {
        let deleted = MultiplayerBannerState.resolve(
            shareRole: .viewer,
            isReadOnly: true,
            isFrozen: false,
            isArchived: true,
            shareRemovalReason: "chat_deleted",
            canFork: true
        )
        XCTAssertEqual(deleted, .deleted)
        XCTAssertTrue(deleted.isLocked)
        XCTAssertTrue(deleted.isRemoved)
        XCTAssertEqual(deleted.bannerText, "This shared chat was deleted")
        XCTAssertEqual(deleted.teamNotesReadOnlyReason, "This shared chat was deleted. Team Notes are read-only.")

        let revoked = MultiplayerBannerState.resolve(
            shareRole: .driver,
            isReadOnly: true,
            isFrozen: false,
            isArchived: false,
            shareRemovalReason: "access_revoked",
            canFork: true
        )
        XCTAssertEqual(revoked, .accessRevoked)
        XCTAssertTrue(revoked.isLocked)
        XCTAssertTrue(revoked.isRemoved)
        XCTAssertEqual(revoked.bannerText, "Access removed")
        XCTAssertEqual(revoked.teamNotesReadOnlyReason, "Access removed. Team Notes are read-only.")

        let archivedGuest = MultiplayerBannerState.resolve(
            shareRole: .driver,
            isReadOnly: true,
            isFrozen: false,
            isArchived: true,
            shareRemovalReason: nil,
            canFork: true
        )
        XCTAssertEqual(archivedGuest, .archivedReadOnly)
        XCTAssertTrue(archivedGuest.isLocked)
        XCTAssertFalse(archivedGuest.isRemoved)
        XCTAssertTrue(archivedGuest.bannerText?.contains("This shared chat is archived") == true)
        XCTAssertEqual(archivedGuest.teamNotesReadOnlyReason, "This shared chat is archived. Team Notes are read-only.")

        let archivedOwner = MultiplayerBannerState.resolve(
            shareRole: .owner,
            isReadOnly: false,
            isFrozen: false,
            isArchived: true,
            shareRemovalReason: nil,
            canFork: true
        )
        XCTAssertEqual(archivedOwner, .none)
        XCTAssertFalse(archivedOwner.isLocked)
        XCTAssertNil(archivedOwner.teamNotesReadOnlyReason)

        let frozen = MultiplayerBannerState.resolve(
            shareRole: .driver,
            isReadOnly: true,
            isFrozen: true,
            isArchived: false,
            shareRemovalReason: nil,
            canFork: false
        )
        XCTAssertEqual(frozen, .frozen(canFork: false))
        XCTAssertTrue(frozen.isLocked)
        XCTAssertNil(frozen.teamNotesReadOnlyReason)

        let viewer = MultiplayerBannerState.resolve(
            shareRole: .viewer,
            isReadOnly: true,
            isFrozen: false,
            isArchived: false,
            shareRemovalReason: nil,
            canFork: true
        )
        XCTAssertEqual(viewer, .viewerReadOnly)
        XCTAssertTrue(viewer.isLocked)
        XCTAssertNil(viewer.teamNotesReadOnlyReason)
    }

    func testControlGrantExpireReasonLabels() {
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("share_archived"),
            "Control ended — this shared chat was archived"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("share_deleted"),
            "Control ended — this shared chat was deleted"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("share_frozen"),
            "Control ended — this shared chat is frozen"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("turn_consumed"),
            "Control ended — granted turn completed"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("time_elapsed"),
            "Control ended — grant timed out"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel(nil),
            "Control grant expired"
        )
    }
}
