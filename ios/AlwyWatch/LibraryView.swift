// SPDX-License-Identifier: AGPL-3.0-or-later
import SwiftUI

private enum LibTab: CaseIterable {
    case recommended, browse, collections, categories

    var label: String {
        switch self {
        case .recommended: return tr("Recommended")
        case .browse: return tr("Library")
        case .collections: return tr("Collections")
        case .categories: return tr("Categories")
        }
    }
}

/// A library like Plex (Android's LibraryScreen): Recommended (the home rails, only this
/// library's kind), Browse (the whole library, sortable), Collections and Categories (genres).
/// `recent`: opened from "Recently added", on Browse newest first.
struct LibraryView: View {
    let account: String
    let libraryId: String
    let title: String
    @State private var tab: LibTab
    private let recent: Bool

    init(account: String, libraryId: String, title: String, recent: Bool = false) {
        self.account = account
        self.libraryId = libraryId
        self.title = title
        self.recent = recent
        _tab = State(initialValue: recent ? .browse : .recommended)
    }

    var body: some View {
        VStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(LibTab.allCases, id: \.self) { t in
                        TextTab(label: t.label, selected: tab == t) { tab = t }
                    }
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
            }
            switch tab {
            case .recommended: LibraryRecommended(account: account, libraryId: libraryId, title: title)
            case .browse: LibraryGrid(account: account, libraryId: libraryId, initialSort: recent ? .dateAdded : .title)
            case .collections: LibraryCollections(account: account, libraryId: libraryId)
            case .categories: LibraryCategories(account: account, libraryId: libraryId, title: title)
            }
        }
        .background(Palette.background.ignoresSafeArea())
        .navigationTitle(title)
        // Back from a genre or a collection through one of its tabs: that tab.
        .onAppear {
            if let p = LibraryTabs.pending, p.0 == libraryId {
                tab = p.1
                LibraryTabs.pending = nil
            }
        }
    }
}

/// A tab asked of the library page below (from a genre or collection page).
private enum LibraryTabs {
    @MainActor static var pending: (String, LibTab)?
    /// A saga's ✕ or Library tab: that library's Browse opens on its sagas.
    @MainActor static var sagas: String?
}

/// A library tab: text with an accent line under the chosen one (Plex's tabs, our colours).
private struct TextTab: View {
    let label: String
    let selected: Bool
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            VStack(spacing: 6) {
                Text(label)
                    .font(.subheadline.weight(.bold))
                    .foregroundStyle(selected ? Palette.onSurface : Palette.muted)
                Capsule().fill(selected ? Palette.accent : Color.clear).frame(width: 26, height: 3)
            }
            .padding(.horizontal, 8).padding(.vertical, 4)
        }
        .buttonStyle(.plain)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// A library narrowed to a genre or a collection: the library's tabs stay above it (Categories
/// or Collections chosen, then the genre's name with ✕), like the library itself.
struct FilteredLibraryView: View {
    @Environment(\.dismiss) private var dismiss
    let account: String
    let libraryId: String
    let title: String
    let genreId: String?
    let collectionId: String?
    @EnvironmentObject var model: AppModel

    /// A saga lives in Library (Movies → Sagas); other collections in Collections.
    private var own: LibTab {
        if genreId != nil { return .categories }
        let saga = collectionId.flatMap { id in
            model.core.cachedCollections(accountId: account, libraryId: libraryId)?.first { $0.id == id }
        }.map { model.core.isSaga(item: $0) } ?? false
        return saga ? .browse : .collections
    }

    var body: some View {
        VStack(spacing: 0) {
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    ForEach(LibTab.allCases, id: \.self) { t in
                        TextTab(label: t.label, selected: t == own) { back(to: t) }
                    }
                    Text("›").foregroundStyle(Palette.muted)
                    Button { back(to: own) } label: {
                        chip("\(title)  ✕", selected: true)
                    }
                    .buttonStyle(.plain)
                    .accessibilityAddTraits(.isSelected)
                }
                .padding(.horizontal, 16)
                .padding(.vertical, 8)
            }
            LibraryGrid(account: account, libraryId: libraryId, genreId: genreId, collectionId: collectionId)
        }
        .background(Palette.background.ignoresSafeArea())
        .navigationTitle(title)
    }

    private func back(to t: LibTab) {
        LibraryTabs.pending = (libraryId, t)
        // From a saga: Library opens on the sagas again.
        if t == .browse, own == .browse { LibraryTabs.sagas = libraryId }
        dismiss()
    }

    private func chip(_ label: String, selected: Bool) -> some View {
        Text(label)
            .font(.subheadline.weight(.semibold))
            .padding(.horizontal, 16).padding(.vertical, 9)
            .foregroundStyle(selected ? Color.black : Palette.onSurface)
            .background(selected ? Palette.accent : Palette.surfaceHigh, in: Capsule())
    }
}

/// The home's rails, keeping this library's kind only (movies, or shows and their episodes).
private struct LibraryRecommended: View {
    @EnvironmentObject var model: AppModel
    let account: String
    let libraryId: String
    let title: String
    @State private var home: Home?
    @State private var error: String?

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 26) {
                if let home {
                    let kind = home.libraries.first { $0.id == libraryId }?.kind
                    let watching = home.continueWatching.filter { keep($0, kind) }
                    if !watching.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            SectionTitle(title: tr("Continue watching"), seeAll: .continueWatching(account: account))
                            ScrollView(.horizontal, showsIndicators: false) {
                                LazyHStack(alignment: .top, spacing: 12) {
                                    ForEach(watching) { item in
                                        NavigationLink(value: Route.detail(account: account, itemId: item.id)) {
                                            PosterCard(account: account, item: item)
                                        }
                                        .buttonStyle(.plain)
                                        .contextMenu { ItemMenu(account: account, item: item, inContinue: true) {} }
                                    }
                                }
                                .padding(.horizontal, 16)
                            }
                        }
                    }
                    if let rail = home.latest.first(where: { $0.library.id == libraryId }), !rail.items.isEmpty {
                        VStack(alignment: .leading, spacing: 10) {
                            // Browse, newest first.
                            SectionTitle(title: tr("Recently added"), seeAll: .library(account: account, id: libraryId, title: title, recent: true))
                            ScrollView(.horizontal, showsIndicators: false) {
                                LazyHStack(alignment: .top, spacing: 12) {
                                    ForEach(rail.items) { item in
                                        let note = rail.notes.first { $0.itemId == item.id }
                                        NavigationLink(value: Route.detail(account: account, itemId: note?.openId ?? item.id)) {
                                            VStack(alignment: .leading, spacing: 6) {
                                                PosterCard(account: account, item: item)
                                                if let label = note?.label {
                                                    Text(label).font(.caption2.weight(.semibold)).foregroundStyle(Palette.accent)
                                                        .lineLimit(1).frame(width: 120, alignment: .leading)
                                                }
                                            }
                                        }
                                        .buttonStyle(.plain)
                                        .contextMenu { ItemMenu(account: account, item: item) {} }
                                    }
                                }
                                .padding(.horizontal, 16)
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
        .task {
            if home == nil, let cached = (try? model.core.cachedHome(accountId: account)) ?? nil { home = cached }
            await refresh(force: false)
        }
        .refreshable { await refresh(force: true) }
    }

    private func keep(_ item: Item, _ kind: LibraryKind?) -> Bool {
        switch kind {
        case .movies?: return item.kind == .movie
        case .shows?: return item.kind == .episode || item.kind == .series
        default: return true
        }
    }

    private func refresh(force: Bool) async {
        do {
            home = try await model.core.refreshHome(accountId: account, force: force)
            error = nil
        } catch {
            if home == nil { self.error = message(error) }
        }
    }
}

/// Collections of a library, as posters; one opens its titles.
private struct LibraryCollections: View {
    @EnvironmentObject var model: AppModel
    let account: String
    let libraryId: String
    @State private var list: [Item]?
    @State private var error: String?

    var body: some View {
        ScrollView {
            if let list, list.isEmpty {
                Text(tr("No collections in this library.")).foregroundStyle(Palette.muted)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(16)
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 104), spacing: 12, alignment: .top)], spacing: 18) {
                ForEach(list ?? []) { c in
                    NavigationLink(value: Route.filtered(account: account, libraryId: libraryId, title: c.title, genreId: nil, collectionId: c.id)) {
                        GridPoster(account: account, item: c)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(16)
            ErrorText(text: error).padding(.horizontal, 16)
        }
        .task {
            // Sagas are in Library (Movies → Sagas); here the other collections.
            if list == nil { list = model.core.cachedCollections(accountId: account, libraryId: libraryId)?.filter { !model.core.isSaga(item: $0) } }
            await refresh(force: false)
        }
        .refreshable { await refresh(force: true) }
    }

    private func refresh(force: Bool) async {
        do {
            list = try await model.core.refreshCollections(accountId: account, libraryId: libraryId, force: force)
                .filter { !model.core.isSaga(item: $0) }
            error = nil
        } catch {
            if list == nil { self.error = message(error) }
        }
    }
}

/// Genres of a library; one opens the library narrowed to it.
private struct LibraryCategories: View {
    @EnvironmentObject var model: AppModel
    let account: String
    let libraryId: String
    let title: String
    @State private var list: [Genre]?
    @State private var error: String?

    var body: some View {
        List {
            if let error { ErrorText(text: error) }
            ForEach(list ?? [], id: \.id) { g in
                NavigationLink(value: Route.filtered(account: account, libraryId: libraryId, title: g.name, genreId: g.id, collectionId: nil)) {
                    Text(g.name)
                }
            }
            .listRowBackground(Palette.surface)
        }
        .scrollContentBackground(.hidden)
        .task {
            if list == nil { list = model.core.cachedGenres(accountId: account, libraryId: libraryId) }
            await refresh(force: false)
        }
        .refreshable { await refresh(force: true) }
    }

    private func refresh(force: Bool) async {
        do {
            list = try await model.core.refreshGenres(accountId: account, libraryId: libraryId, force: force)
            error = nil
        } catch {
            if list == nil { self.error = message(error) }
        }
    }
}

/// A library's titles as a sortable poster grid (Browse), or narrowed to a genre or a
/// collection; the next page fetched before the end is reached. Plex's row above it: Movies ▾ /
/// Sagas, All ▾ / Unwatched, the order, the count; and the A–Z bar in title order.
struct LibraryGrid: View {
    @EnvironmentObject var model: AppModel
    let account: String
    let libraryId: String
    var genreId: String?
    var collectionId: String?
    var initialSort = SortBy.title

    private static let pageSize: UInt32 = 60
    @State private var items: [Item] = []
    @State private var total: UInt32 = 0
    @State private var loading = false
    @State private var sort: SortBy?
    @State private var unwatched = false
    @State private var sagas = false
    @State private var sagaList: [Item] = []
    @State private var error: String?

    /// A collection keeps its own order (saga order); libraries and genres sort.
    private var sortable: Bool { collectionId == nil }
    private var whole: Bool { genreId == nil && collectionId == nil }
    private var current: SortBy { sort ?? initialSort }
    private var showAz: Bool { sagas || (current == .title && sortable && total > 40) }
    private static let letters = ["#"] + (65...90).map { String(UnicodeScalar(UInt8($0))) }

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    HStack(spacing: 8) {
                        if whole, !sagaList.isEmpty {
                            dropdown(sagas ? tr("Sagas") : tr("Movies"), [(tr("Movies"), !sagas, { sagas = false }), (tr("Sagas"), sagas, { sagas = true })])
                        }
                        if !sagas {
                            dropdown(unwatched ? tr("Unwatched") : tr("All"), [(tr("All"), !unwatched, { unwatched = false }), (tr("Unwatched"), unwatched, { unwatched = true })])
                            if sortable {
                                dropdown(label(current), [SortBy.title, .dateAdded, .releaseDate].map { s in (label(s), current == s, { sort = s }) })
                            }
                        }
                        // Always one line, empty until the count is known (nothing jumps).
                        Text(countText).font(.subheadline).foregroundStyle(Palette.muted)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.horizontal, 16)
                .padding(.top, 4)
                .id("top")
                ErrorText(text: error).padding(.horizontal, 16)
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 104), spacing: 12, alignment: .top)], spacing: 18) {
                    if sagas {
                        // A saga opens as its movies (in saga order).
                        ForEach(sagaList) { c in
                            NavigationLink(value: Route.filtered(account: account, libraryId: libraryId, title: c.title, genreId: nil, collectionId: c.id)) {
                                GridPoster(account: account, item: c)
                            }
                            .buttonStyle(.plain)
                            .id(c.id)
                        }
                    } else {
                        ForEach(items) { item in
                            NavigationLink(value: Route.detail(account: account, itemId: item.id)) {
                                GridPoster(account: account, item: item)
                            }
                            .buttonStyle(.plain)
                            .contextMenu { ItemMenu(account: account, item: item) {} }
                            .id(item.id)
                            .onAppear {
                                if let i = items.firstIndex(where: { $0.id == item.id }), i >= items.count - 12 { Task { await more() } }
                            }
                        }
                    }
                }
                .padding(.leading, 16)
                .padding(.trailing, showAz ? 34 : 16)
                .padding(.vertical, 16)
                if !sagas, total == 0, items.isEmpty, error == nil, !loading {
                    Text(tr("Nothing here.")).foregroundStyle(Palette.muted).frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 16)
                }
            }
            .overlay(alignment: .trailing) {
                if showAz {
                    VStack(spacing: 0) {
                        ForEach(Self.letters, id: \.self) { l in
                            Button { Task { await jump(to: l, proxy: proxy) } } label: {
                                Text(l).font(.system(size: 11, weight: .bold)).foregroundStyle(Palette.muted)
                                    .frame(width: 22, height: 17)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                    .padding(.vertical, 4)
                    .background(Color.black.opacity(0.45), in: RoundedRectangle(cornerRadius: 10))
                    .padding(.trailing, 4)
                }
            }
        }
        .task(id: "\(current)|\(unwatched)") { await first() }
        .task { await loadSagas() }
        .onAppear {
            if LibraryTabs.sagas == libraryId, whole {
                sagas = true
                LibraryTabs.sagas = nil
            }
        }
        .refreshable { await first(force: true) }
    }

    private var countText: String {
        let n = sagas ? sagaList.count : Int(total)
        if n <= 0 { return " " }
        return sagas
            ? trn("{count} saga", "{count} sagas", n, ["count": n.formatted()])
            : trn("{count} title", "{count} titles", n, ["count": n.formatted()])
    }

    private func label(_ s: SortBy) -> String {
        switch s {
        case .dateAdded: return tr("Recently added")
        case .releaseDate: return tr("Release date")
        default: return tr("By title")
        }
    }

    private func dropdown(_ title: String, _ options: [(String, Bool, () -> Void)]) -> some View {
        Menu {
            ForEach(options.indices, id: \.self) { i in
                Button { options[i].2() } label: {
                    if options[i].1 { Label(options[i].0, systemImage: "checkmark") } else { Text(options[i].0) }
                }
            }
        } label: {
            Text("\(title)  ▾")
                .font(.subheadline.weight(.semibold))
                .padding(.horizontal, 14).padding(.vertical, 8)
                .foregroundStyle(Palette.onSurface)
                .background(Palette.surfaceHigh, in: Capsule())
        }
    }

    private func query(start: UInt32) -> ItemQuery {
        ItemQuery(
            libraryId: libraryId, start: start, limit: Self.pageSize, sortBy: current,
            descending: current != .title, unplayedOnly: unwatched, search: nil, genreId: genreId, collectionId: collectionId
        )
    }

    private func loadSagas() async {
        guard whole else { return }
        if sagaList.isEmpty, let c = model.core.cachedCollections(accountId: account, libraryId: libraryId) {
            sagaList = sorted(c)
        }
        if let c = try? await model.core.refreshCollections(accountId: account, libraryId: libraryId, force: false) {
            sagaList = sorted(c)
        }
    }

    private func sorted(_ c: [Item]) -> [Item] {
        // Named without "- Saga": under the Sagas menu it says nothing.
        c.filter { model.core.isSaga(item: $0) }
            .map { var i = $0; i.title = model.core.sagaName(title: i.title); return i }
            .sorted { $0.title.lowercased() < $1.title.lowercased() }
    }

    /// A title's letter: "#" for digits and signs, "É" as "E".
    private static func letter(of title: String) -> String {
        let c = title.folding(options: .diacriticInsensitive, locale: nil).uppercased().first { $0.isLetter || $0.isNumber }
        guard let c, c.isASCII, c.isLetter else { return "#" }
        return String(c)
    }

    /// The A–Z bar: the pages up to the letter's first title (fetched together), then there.
    private func jump(to letter: String, proxy: ScrollViewProxy) async {
        if letter == "#" {
            withAnimation { proxy.scrollTo("top", anchor: .top) }
            return
        }
        if sagas {
            if let s = sagaList.first(where: { Self.letter(of: $0.title) >= letter }) {
                withAnimation { proxy.scrollTo(s.id, anchor: .top) }
            }
            return
        }
        let q = query(start: 0)
        guard let at = (try? await model.core.letterIndex(accountId: account, query: q, letter: letter)) ?? nil else { return }
        let index = Int(at)
        if index >= items.count {
            let starts = Array(stride(from: items.count, through: index, by: Int(Self.pageSize)))
            let (core, account) = (model.core, account)
            let pages = await withTaskGroup(of: (Int, [Item]).self) { group in
                for (n, st) in starts.enumerated() {
                    let pq = query(start: UInt32(st))
                    group.addTask {
                        let r = try? await core.refreshItems(accountId: account, query: pq, force: false)
                        return (n, r?.page.items ?? [])
                    }
                }
                var all = [(Int, [Item])]()
                for await p in group { all.append(p) }
                return all.sorted { $0.0 < $1.0 }.flatMap(\.1)
            }
            guard q.sortBy == current else { return }
            var known = Set(items.map(\.id))
            items += pages.filter { known.insert($0.id).inserted }
        }
        if index < items.count {
            withAnimation { proxy.scrollTo(items[index].id, anchor: .top) }
        }
    }

    private func first(force: Bool = false) async {
        let q = query(start: 0)
        loading = true
        defer { loading = false }
        if !force, let cached = (try? model.core.cachedItems(accountId: account, query: q)) ?? nil {
            items = cached.page.items
            total = cached.page.total
        }
        do {
            let r = try await model.core.refreshItems(accountId: account, query: q, force: force)
            // Another sort or filter was picked meanwhile: its own load shows it.
            guard q.sortBy == current, q.unplayedOnly == unwatched else { return }
            items = r.page.items
            total = r.page.total
            error = nil
        } catch {
            if items.isEmpty { self.error = message(error) }
        }
    }

    private func more() async {
        guard !loading, items.count < Int(total) else { return }
        loading = true
        defer { loading = false }
        let q = query(start: UInt32(items.count))
        if let r = try? await model.core.refreshItems(accountId: account, query: q, force: false), q.sortBy == current {
            let known = Set(items.map(\.id))
            items += r.page.items.filter { !known.contains($0.id) }
            total = r.page.total
        }
    }
}

/// A poster that fills its grid cell.
struct GridPoster: View {
    let account: String
    let item: Item

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Color.clear
                .aspectRatio(2 / 3, contentMode: .fit)
                .overlay { ServerImage(account: account, itemId: item.id, image: item.poster, width: 160) }
                .clipShape(RoundedRectangle(cornerRadius: 10))
                .overlay(alignment: .bottom) { ProgressLine(progress: item.progress).padding(8) }
                .overlay(alignment: .topTrailing) {
                    if item.user.played && item.progress == nil {
                        Image(systemName: "checkmark.circle.fill")
                            .foregroundStyle(Palette.accent, Color.black.opacity(0.6))
                            .padding(6)
                    } else if let n = item.user.unplayedCount, n > 0, item.kind == .series {
                        Text("\(n)")
                            .font(.caption2.weight(.bold))
                            .foregroundStyle(.black)
                            .padding(.horizontal, 6).padding(.vertical, 2)
                            .background(Palette.accent, in: Capsule())
                            .padding(6)
                    }
                }
            Text(item.cardTitle).font(.footnote.weight(.semibold)).lineLimit(1)
            Text(item.subtitle).font(.caption2).foregroundStyle(Palette.muted).lineLimit(1)
        }
    }
}
