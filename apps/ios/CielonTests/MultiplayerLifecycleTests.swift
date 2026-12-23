import XCTest
@testable import Cielon

final class MultiplayerLifecycleTests: XCTestCase {
    private func sharedItem(
        id: String,
        role: ShareRole = .viewer,
        frozen: Bool = false,
        readOnly: Bool = true,
        archived: Bool = false,
        memberCount: UInt32 = 2,
        supportsControlGrants: Bool = true,
        ownerDrivenReason: String? = nil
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
            supportsControlGrants: supportsControlGrants,
            archived: archived,
            ownerDrivenReason: ownerDrivenReason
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
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("provider_tos_owner_only", ownerDrivenReason: "antigravity_consumer_oauth"),
            "Control ended — Google Antigravity individual OAuth accounts are owner-driven"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("provider_tos_owner_only", ownerDrivenReason: "codex_consumer_oauth"),
            "Control ended — OpenAI Codex individual OAuth accounts are owner-driven"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("provider_tos_owner_only", ownerDrivenReason: "claude_consumer_oauth"),
            "Control ended — Claude individual OAuth accounts are owner-driven"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("provider_tos_owner_only", ownerDrivenReason: "unverified_provider_auth"),
            "Control ended — this agent's credential provenance cannot be verified as shareable"
        )
        XCTAssertEqual(
            MultiplayerFormat.controlGrantExpireReasonLabel("provider_tos_owner_only"),
            "Control ended — individual OAuth accounts are owner-driven under provider Terms"
        )
    }

    func testOwnerDrivenCopyCoversAllConsumerOAuthProvidersAndGenericFallback() {
        XCTAssertEqual(
            MultiplayerFormat.ownerDrivenTitle("antigravity_consumer_oauth"),
            "Owner-driven · Google Antigravity OAuth"
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("antigravity_consumer_oauth").contains("Google Antigravity's Terms of Service")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("antigravity_consumer_oauth").contains("Team Notes")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("antigravity_consumer_oauth").contains("Fork & Propose")
        )

        XCTAssertEqual(
            MultiplayerFormat.ownerDrivenTitle("codex_consumer_oauth"),
            "Owner-driven · OpenAI Codex OAuth"
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("codex_consumer_oauth").contains("OpenAI's Terms of Use")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("codex_consumer_oauth").contains("OPENAI_API_KEY")
        )

        XCTAssertEqual(
            MultiplayerFormat.ownerDrivenTitle("claude_consumer_oauth"),
            "Owner-driven · Claude OAuth"
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("claude_consumer_oauth").contains("Anthropic's Consumer Terms")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("claude_consumer_oauth").contains("ANTHROPIC_API_KEY")
        )

        XCTAssertEqual(
            MultiplayerFormat.ownerDrivenTitle("unverified_provider_auth"),
            "Owner-driven · Unverified provider auth"
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("unverified_provider_auth").contains("credential provenance cannot be verified")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("unverified_provider_auth").contains("Team Notes")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("unverified_provider_auth").contains("Fork & Propose")
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("unverified_provider_auth").contains("verified API key")
        )

        XCTAssertEqual(
            MultiplayerFormat.ownerDrivenTitle("provider_tos_owner_only"),
            "Owner-driven session"
        )
        XCTAssertTrue(
            MultiplayerFormat.ownerDrivenNotice("future_provider_oauth").contains("This provider's Terms keep individual OAuth accounts owner-driven")
        )
        XCTAssertNil(MultiplayerFormat.normalizedOwnerDrivenReason("   "))
    }

    func testOwnerDrivenBannerAppliesToViewersAndPreservedDriversButNotOwners() {
        let viewerState = MultiplayerBannerState.resolve(
            shareRole: .viewer,
            isReadOnly: true,
            isFrozen: false,
            isArchived: false,
            shareRemovalReason: nil,
            canFork: true,
            ownerDrivenReason: "antigravity_consumer_oauth"
        )
        XCTAssertEqual(viewerState, .ownerDriven(reason: "antigravity_consumer_oauth"))
        XCTAssertTrue(viewerState.isLocked)
        XCTAssertTrue(viewerState.isOwnerDriven)
        XCTAssertEqual(viewerState.bannerText, "Owner-driven · Google Antigravity OAuth")
        XCTAssertTrue(viewerState.bannerDetail?.contains("Team Notes or Fork & Propose") == true)
        XCTAssertEqual(viewerState.composerPlaceholder, "Owner-driven — use Team Notes or Fork")
        XCTAssertNil(viewerState.teamNotesReadOnlyReason)

        // Preserved permanent Driver sees owner-driven notice instead of misleading Driver mode.
        let preservedDriverState = MultiplayerBannerState.resolve(
            shareRole: .driver,
            isReadOnly: false,
            isFrozen: false,
            isArchived: false,
            shareRemovalReason: nil,
            canFork: true,
            ownerDrivenReason: "codex_consumer_oauth"
        )
        XCTAssertEqual(preservedDriverState, .ownerDriven(reason: "codex_consumer_oauth"))
        XCTAssertTrue(preservedDriverState.isLocked)
        XCTAssertEqual(preservedDriverState.bannerText, "Owner-driven · OpenAI Codex OAuth")
        XCTAssertTrue(preservedDriverState.bannerDetail?.contains("OpenAI's Terms of Use") == true)
        XCTAssertNil(preservedDriverState.teamNotesReadOnlyReason)

        // Preserved permanent Driver with unverified_provider_auth also stays locked with accurate notice.
        let unverifiedDriverState = MultiplayerBannerState.resolve(
            shareRole: .driver,
            isReadOnly: false,
            isFrozen: false,
            isArchived: false,
            shareRemovalReason: nil,
            canFork: true,
            ownerDrivenReason: "unverified_provider_auth"
        )
        XCTAssertEqual(unverifiedDriverState, .ownerDriven(reason: "unverified_provider_auth"))
        XCTAssertTrue(unverifiedDriverState.isLocked)
        XCTAssertEqual(unverifiedDriverState.bannerText, "Owner-driven · Unverified provider auth")
        XCTAssertTrue(unverifiedDriverState.bannerDetail?.contains("credential provenance cannot be verified") == true)
        XCTAssertNil(unverifiedDriverState.teamNotesReadOnlyReason)

        // Owner can still drive their own consumer OAuth session normally.
        let ownerState = MultiplayerBannerState.resolve(
            shareRole: .owner,
            isReadOnly: false,
            isFrozen: false,
            isArchived: false,
            shareRemovalReason: nil,
            canFork: true,
            ownerDrivenReason: "claude_consumer_oauth"
        )
        XCTAssertEqual(ownerState, .none)
        XCTAssertFalse(ownerState.isLocked)

        // Higher-severity lifecycle states still take priority over owner-driven.
        XCTAssertEqual(
            MultiplayerBannerState.resolve(
                shareRole: .driver,
                isReadOnly: true,
                isFrozen: false,
                isArchived: false,
                shareRemovalReason: "chat_deleted",
                canFork: true,
                ownerDrivenReason: "antigravity_consumer_oauth"
            ),
            .deleted
        )
        XCTAssertEqual(
            MultiplayerBannerState.resolve(
                shareRole: .viewer,
                isReadOnly: true,
                isFrozen: true,
                isArchived: false,
                shareRemovalReason: nil,
                canFork: true,
                ownerDrivenReason: "antigravity_consumer_oauth"
            ),
            .frozen(canFork: true)
        )
    }

    func testRequestControlDisabledWhenOwnerDrivenReasonPresent() {
        XCTAssertTrue(
            MultiplayerFormat.canRequestControl(
                shareRole: .viewer,
                isFrozen: false,
                isArchived: false,
                shareRemovalReason: nil,
                supportsControlGrants: true,
                ownerDrivenReason: nil,
                drivingEnabled: true
            )
        )
        XCTAssertFalse(
            MultiplayerFormat.canRequestControl(
                shareRole: .viewer,
                isFrozen: false,
                isArchived: false,
                shareRemovalReason: nil,
                supportsControlGrants: true,
                ownerDrivenReason: "antigravity_consumer_oauth",
                drivingEnabled: true
            )
        )
        XCTAssertFalse(
            MultiplayerFormat.canRequestControl(
                shareRole: .viewer,
                isFrozen: false,
                isArchived: false,
                shareRemovalReason: nil,
                supportsControlGrants: true,
                ownerDrivenReason: "unverified_provider_auth",
                drivingEnabled: true
            )
        )
        XCTAssertFalse(
            MultiplayerFormat.canRequestControl(
                shareRole: .viewer,
                isFrozen: false,
                isArchived: false,
                shareRemovalReason: nil,
                supportsControlGrants: false,
                ownerDrivenReason: nil,
                drivingEnabled: true
            )
        )
        XCTAssertFalse(
            MultiplayerFormat.canRequestControl(
                shareRole: .driver,
                isFrozen: false,
                isArchived: false,
                shareRemovalReason: nil,
                supportsControlGrants: true,
                ownerDrivenReason: nil,
                drivingEnabled: true
            )
        )
    }

    func testProviderTosErrorMappingCoversTaggedJsonRawAndGenericFallback() {
        let agyTagged = MultiplayerFormat.providerTosError(
            fromMessage: "provider_tos_owner_only:antigravity_consumer_oauth"
        )
        XCTAssertTrue(agyTagged?.contains("Google Antigravity's Terms of Service") == true)

        let codexJson = MultiplayerFormat.providerTosError(
            fromMessage: #"HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"codex_consumer_oauth"}"#
        )
        XCTAssertTrue(codexJson?.contains("OpenAI's Terms of Use") == true)

        let claudeRaw = MultiplayerFormat.providerTosError(
            fromMessage: "Anthropic Consumer Terms do not allow sharing an individual Claude account across users."
        )
        XCTAssertTrue(claudeRaw?.contains("Anthropic's Consumer Terms") == true)

        let unverifiedTagged = MultiplayerFormat.providerTosError(
            fromMessage: "provider_tos_owner_only:unverified_provider_auth"
        )
        XCTAssertTrue(unverifiedTagged?.contains("credential provenance cannot be verified") == true)

        let unverifiedJson = MultiplayerFormat.providerTosError(
            fromMessage: #"HTTP 403 Forbidden: {"error":"provider_tos_owner_only","reason":"unverified_provider_auth"}"#
        )
        XCTAssertTrue(unverifiedJson?.contains("credential provenance cannot be verified") == true)

        let unverifiedRaw = MultiplayerFormat.providerTosError(
            fromMessage: "This agent's credential provenance cannot be verified as shareable across users. Keep teammates as Viewers (Team Notes and Fork & Propose remain available), or use a verified API key / enterprise auth / Org Cloud for shared driving."
        )
        XCTAssertTrue(unverifiedRaw?.contains("verified API key") == true)

        let unverifiedFallback = MultiplayerFormat.providerTosError(
            fromMessage: "provider_tos_owner_only",
            fallbackReason: "unverified_provider_auth"
        )
        XCTAssertTrue(unverifiedFallback?.contains("credential provenance cannot be verified") == true)

        let bareWithFallback = MultiplayerFormat.providerTosError(
            fromMessage: "provider_tos_owner_only",
            fallbackReason: "claude_consumer_oauth"
        )
        XCTAssertTrue(bareWithFallback?.contains("Anthropic's Consumer Terms") == true)

        let bareGeneric = MultiplayerFormat.providerTosError(fromMessage: "provider_tos_owner_only")
        XCTAssertTrue(bareGeneric?.contains("Individual OAuth accounts on this provider are owner-driven") == true)

        XCTAssertNil(MultiplayerFormat.providerTosError(fromMessage: "network timeout"))

        let sendMapped = MultiplayerFormat.sendErrorMessage(
            CoreError.HostError(message: "provider_tos_owner_only:codex_consumer_oauth")
        )
        XCTAssertTrue(sendMapped.contains("OpenAI's Terms of Use"))
        XCTAssertFalse(sendMapped.contains("Couldn't send"))

        let sendRegular = MultiplayerFormat.sendErrorMessage(
            CoreError.Network(message: "offline")
        )
        XCTAssertEqual(sendRegular, "Couldn't send: offline")
    }

    func testSharedMetaPreservesNormalizedOwnerDrivenReason() {
        let share = sharedItem(
            id: "chat-agy",
            role: .driver,
            readOnly: false,
            supportsControlGrants: false,
            ownerDrivenReason: "  antigravity_consumer_oauth  "
        )
        let meta = AppModel.sharedMeta(share)
        XCTAssertEqual(meta.ownerDrivenReason, "antigravity_consumer_oauth")

        let blankShare = sharedItem(
            id: "chat-blank",
            role: .viewer,
            ownerDrivenReason: "   "
        )
        XCTAssertNil(AppModel.sharedMeta(blankShare).ownerDrivenReason)
    }
}
