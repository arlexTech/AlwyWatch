// SPDX-License-Identifier: AGPL-3.0-or-later
import SwiftUI

/// The home (Android's HomeScreen, phone layout): continue watching, the libraries, then what
/// was added recently in each. Rendered from the core's cache, then refreshed.
struct HomeView: View {
    @EnvironmentObject var model: AppModel
    @State private var home: Home?
    /// Account of every item and library of `home` (several servers shown together).
    @State private var owners: [String: String] = [:]
    /// Several servers shown together: cards are marked with their server.
    @State private var combined = false
    @State private var error: String?
    /// Downloads mode: the home made of what is on this phone (the top bar toggles it).
    @State private var offline = false
    /// "Settings" from the profile switcher.
    @State private var goSettings = false
    /// A screen asked by a card's menu (details, the show).
    @State private var opened: Route?

    var body: some View {
        let account = model.account ?? ""
        // Every server, preferred first, when shown together (Settings → Servers); else this one.
        let ids = model.listAccounts()
        ScrollView {
            if offline {
                DownloadsHomeContent(accounts: Set(ids))
                    .padding(.vertical, 12)
            } else {
                online(account)
            }
        }
        .background(Palette.background.ignoresSafeArea())
        .safeAreaInset(edge: .top, spacing: 0) {
            HomeTopBar(offline: offline, goSettings: $goSettings) {
                offline.toggle()
                try? model.core.setSetting(key: "ui.downloads_mode", value: offline ? "1" : "0")
            }
        }
        .navigationDestination(isPresented: $goSettings) { SettingsScreen() }
        .navigationDestination(isPresented: Binding(get: { opened != nil }, set: { if !$0 { opened = nil } })) {
            if let opened { routeView(opened) }
        }
        .toolbar(.hidden, for: .navigationBar)
        .refreshable { await refresh(force: true) }
        .onAppear { offline = model.core.getSettingOr("ui.downloads_mode", "0") == "1" }
        .task(id: ids.joined(separator: "|")) {
            showCached(ids)
            await refresh(force: false)
        }
        // Back from playing (here or from a title's page): where you stopped, what's next.
        .onReceive(NotificationCenter.default.publisher(for: .playbackEnded)) { _ in
            Task { await refresh(force: true) }
        }
    }

    /// The account an item or library of the home comes from.
    private func owner(_ id: String, _ fallback: String) -> String { owners[id] ?? fallback }

    /// "plex"/"jellyfin" for a card's server mark, only when several servers are shown.
    private func badge(_ id: String) -> String? {
        guard combined, let o = owners[id], let a = model.accounts.first(where: { $0.id == o }) else { return nil }
        return a.kind == .plex ? "plex" : "jellyfin"
    }

    private func online(_ account: String) -> some View {
            LazyVStack(alignment: .leading, spacing: 26) {
                if let home {
                    if !home.continueWatching.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            SectionTitle(title: tr("Continue watching"), seeAll: .continueWatching(account: account))
                            ScrollView(.horizontal, showsIndicators: false) {
                                LazyHStack(alignment: .top, spacing: 12) {
                                    ForEach(home.continueWatching) { item in
                                        let a = owner(item.id, account)
                                        // Its page (Resume is its first button), as on every app.
                                        NavigationLink(value: Route.detail(account: a, itemId: item.id)) {
                                            PosterCard(account: a, item: item, server: badge(item.id))
                                        }
                                        .buttonStyle(.plain)
                                        .contextMenu {
                                            ItemMenu(account: a, item: item, inContinue: true, open: { opened = $0 }) {
                                                Task { await refresh(force: true) }
                                            }
                                        }
                                    }
                                }
                                .padding(.horizontal, 16)
                            }
                        }
                    }
                    // After what the user is watching, before the "new" rows (as on Android):
                    // invitations to watch together waiting for an answer, then Leaving soon.
                    if model.core.keepActive() { TogetherRail() }
                    LeavingSoonRail()
                    if !home.libraries.isEmpty {
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(home.libraries, id: \.id) { lib in
                                    NavigationLink(value: Route.library(account: owner(lib.id, account), id: lib.id, title: lib.title)) {
                                        Text(lib.title)
                                            .font(.subheadline.weight(.semibold))
                                            .padding(.horizontal, 16)
                                            .padding(.vertical, 9)
                                            .background(Palette.surfaceHigh, in: Capsule())
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                            .padding(.horizontal, 16)
                        }
                    }
                    ForEach(home.latest, id: \.library.id) { rail in
                        if !rail.items.isEmpty {
                            VStack(alignment: .leading, spacing: 10) {
                                SectionTitle(
                                    title: tr("Recently added in {library}", ["library": rail.library.title]),
                                    seeAll: .library(account: owner(rail.library.id, account), id: rail.library.id, title: rail.library.title, recent: true)
                                )
                                ScrollView(.horizontal, showsIndicators: false) {
                                    LazyHStack(alignment: .top, spacing: 12) {
                                        ForEach(rail.items) { item in
                                            let note = rail.notes.first { $0.itemId == item.id }
                                            let a = owner(item.id, account)
                                            NavigationLink(value: Route.detail(account: owners[note?.openId ?? item.id] ?? a, itemId: note?.openId ?? item.id)) {
                                                RailCard(account: a, item: item, note: note?.label, server: badge(item.id))
                                            }
                                            .buttonStyle(.plain)
                                            .contextMenu { ItemMenu(account: a, item: item) { Task { await refresh(force: true) } } }
                                        }
                                    }
                                    .padding(.horizontal, 16)
                                }
                            }
                        }
                    }
                } else if error == nil {
                    Color.clear.frame(height: 300)
                }
                ErrorText(text: error).padding(.horizontal, 16)
            }
            .padding(.vertical, 12)
    }

    /// One home from the given accounts (the core merges: a title on several servers once,
    /// from the preferred, first, one).
    private func show(_ ids: [String], _ homes: [Home?]) {
        var parts: [AccountHome] = []
        for (i, a) in ids.enumerated() {
            if i < homes.count, let h = homes[i] { parts.append(AccountHome(accountId: a, home: h)) }
        }
        guard !parts.isEmpty else { return }
        let merged = mergeHomes(homes: parts)
        combined = ids.count > 1
        owners = merged.owners
        home = merged.home
    }

    private func showCached(_ ids: [String]) {
        show(ids, ids.map { a in (try? model.core.cachedHome(accountId: a)) ?? nil })
    }

    private func refresh(force: Bool) async {
        let ids = model.listAccounts()
        guard !ids.isEmpty else { return }
        let core = model.core
        // Every server at once; one that fails keeps its cached home.
        var fresh = [Home?](repeating: nil, count: ids.count)
        var failed: String?
        await withTaskGroup(of: (Int, Home?, String?).self) { group in
            for (i, a) in ids.enumerated() {
                group.addTask {
                    do {
                        let h = try await core.refreshHome(accountId: a, force: force)
                        return (i, h, nil)
                    } catch {
                        return (i, nil, message(error))
                    }
                }
            }
            for await (i, h, reason) in group {
                if let h { fresh[i] = h } else { failed = reason }
            }
        }
        if Task.isCancelled { return }
        var homes: [Home?] = []
        for (i, a) in ids.enumerated() {
            homes.append(fresh[i] ?? ((try? core.cachedHome(accountId: a)) ?? nil))
        }
        show(ids, homes)
        if home == nil {
            error = failed
        } else {
            error = nil
        }
    }
}

/// A poster with the rail's note for shows ("S1 · E6 · Edenia", "New show").
private struct RailCard: View {
    let account: String
    let item: Item
    let note: String?
    var server: String? = nil

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            PosterCard(account: account, item: item, server: server)
            if let note {
                Text(note).font(.caption2.weight(.semibold)).foregroundStyle(Palette.accent).lineLimit(1).frame(width: 120, alignment: .leading)
            }
        }
    }
}

/// Long-press actions on a card: mark watched / unwatched.
/// A card's long press, as on Android: details or the show, watched or not, out of Continue
/// watching, My list.
struct ItemMenu: View {
    @EnvironmentObject var model: AppModel
    let account: String
    let item: Item
    /// Shown in Continue watching (it can be taken out of it).
    var inContinue = false
    /// Opens a screen (the menu has no link of its own); nil: no navigation entries.
    var open: ((Route) -> Void)? = nil
    let changed: () -> Void

    private var series: Bool { item.kind == .series }
    private var playable: Bool { item.kind == .movie || item.kind == .episode }
    private var started: Bool { item.user.positionMs > 0 }

    var body: some View {
        if let open {
            if item.kind == .episode, let sid = item.seriesId {
                Button { open(.detail(account: account, itemId: sid)) } label: {
                    Label(tr("Go to the show"), systemImage: "tv")
                }
            } else {
                Button { open(.detail(account: account, itemId: item.id)) } label: {
                    Label(tr("Details"), systemImage: "info.circle")
                }
            }
        }
        Button {
            act { try await model.core.setPlayed(accountId: account, itemId: item.id, played: !item.user.played) }
        } label: {
            if item.user.played {
                Label(series ? tr("Mark all episodes unwatched") : tr("Mark unwatched"), systemImage: "eye.slash")
            } else {
                Label(series ? tr("Mark all episodes watched") : tr("Mark watched"), systemImage: "checkmark")
            }
        }
        if playable && (!item.user.played || inContinue) && (started || inContinue) {
            Button {
                model.removing = .init(account: account, item: item, changed: changed)
            } label: {
                Label(tr("Remove from Continue watching"), systemImage: "xmark")
            }
        }
        if item.kind == .movie || series {
            let listed = model.core.isWatchlisted(accountId: account, itemId: item.id)
            Button {
                act { try await model.core.setWatchlisted(accountId: account, itemId: item.id, on: !listed) }
            } label: {
                Label(listed ? tr("Remove from my list") : tr("Add to my list"), systemImage: listed ? "bookmark.slash" : "bookmark")
            }
        }
    }

    @MainActor private func act(_ f: @escaping () async throws -> Void) {
        Task {
            do {
                try await f()
            } catch {
                model.failure = tr("Couldn't change it: {error}", ["error": message(error)])
            }
            changed()
        }
    }
}

/// Android's home bar: the name on the left; search and you (settings) on the right.
private struct HomeTopBar: View {
    @EnvironmentObject var model: AppModel
    let offline: Bool
    @EnvironmentObject var host: ProfileHost
    @Binding var goSettings: Bool
    let toggleOffline: () -> Void
    @State private var switching = false
    @ObservedObject private var remote = RemotePhone.shared

    var body: some View {
        HStack(spacing: 4) {
            (Text("alwy") + Text("watch").foregroundColor(Palette.accent))
                .font(.system(size: 28, weight: .heavy))
            Spacer()
            // Play on the TV: while one of my TVs has AlwyWatch open.
            if !remote.devices.isEmpty {
                Button { remote.remote = RemoteTarget(deviceId: nil) } label: {
                    Image(systemName: "tv").font(.title3).frame(width: 44, height: 44)
                }
                .accessibilityLabel(tr("Play on the TV"))
            }
            NavigationLink(value: Route.watchlist) {
                Image(systemName: "bookmark").font(.title3).frame(width: 44, height: 44)
            }
            .accessibilityLabel(tr("My list"))
            NavigationLink(value: Route.search) {
                Image(systemName: "magnifyingglass").font(.title3).frame(width: 44, height: 44)
            }
            .accessibilityLabel(tr("Search"))
            Button(action: toggleOffline) {
                Image(systemName: offline ? "arrow.down.circle.fill" : "arrow.down.circle")
                    .font(.title3)
                    .foregroundStyle(offline ? Palette.accent : Palette.onSurface)
                    .frame(width: 44, height: 44)
            }
            .accessibilityLabel(offline ? tr("Leave downloads") : tr("Downloads"))
            // You: with several profiles on the device, who's watching (one tap to switch, and
            // the settings); else straight to the settings.
            if ProfileStore.list().count > 1 {
                Button { switching = true } label: { avatar }
                    .accessibilityLabel(tr("Switch profile, settings"))
                    .padding(.leading, 6)
            } else {
                NavigationLink(value: Route.settings) { avatar }
                    .accessibilityLabel(tr("Settings"))
                    .padding(.leading, 6)
            }
        }
        .foregroundStyle(Palette.onSurface)
        .padding(.leading, 16)
        .padding(.trailing, 10)
        .padding(.vertical, 6)
        .background(Palette.background)
        .sheet(isPresented: $switching) {
            ProfileSwitcherSheet {
                switching = false
                goSettings = true
            }
            .environmentObject(host)
            .environmentObject(model)
        }
    }

    private var avatar: some View {
        Text(String(model.current?.userName.prefix(1) ?? "?").uppercased())
            .font(.headline)
            .foregroundStyle(Color.black)
            .frame(width: 38, height: 38)
            .background(LinearGradient(colors: [Palette.accent, Color(red: 1, green: 0x6A / 255, blue: 0x3D / 255)], startPoint: .topLeading, endPoint: .bottomTrailing), in: Circle())
    }
}
