// SPDX-License-Identifier: AGPL-3.0-or-later
import AVFoundation
import MediaPlayer
import SwiftUI
import UIKit

/// Play on the TV, the phone side (docs/keep-protocol.md "Play on the TV"), as on Android: my
/// TVs with AlwyWatch open (asked every 20 s while the app is in front), Play asking "This
/// phone" or a TV, and a mini remote.
final class RemotePhone: ObservableObject {
    static let shared = RemotePhone()

    /// My TVs there now (empty: Play starts here, as before).
    @Published private(set) var devices: [RemoteDevice] = []
    /// A title waiting for "This phone" or a TV.
    @Published var asking: Asking?
    /// The mini remote shown (a sheet over everything).
    @Published var remote: RemoteTarget?

    struct Asking: Identifiable {
        let request: PlayRequest
        let onClose: () -> Void
        var id: String { request.id }
    }

    private var job: Task<Void, Never>?

    func start(_ core: AlwyWatch) {
        job?.cancel()
        job = Task {
            while !Task.isCancelled {
                await refresh(core)
                try? await Task.sleep(nanoseconds: 20_000_000_000)
            }
        }
    }

    func stop() {
        job?.cancel()
        job = nil
    }

    @MainActor
    func refresh(_ core: AlwyWatch) async {
        guard core.keepActive() else {
            devices = []
            return
        }
        if let d = try? await core.remoteDevices() { devices = d }
    }

    /// Play: here at once when no TV is there, else ask where.
    @MainActor
    func play(_ request: PlayRequest, core: AlwyWatch, onClose: @escaping () -> Void = {}) {
        if devices.isEmpty {
            PlayerPresenter.shared.play(request, core: core, onClose: onClose)
        } else {
            asking = Asking(request: request, onClose: onClose)
        }
    }
}

/// The mini remote of TV `deviceId` (nil: the list of my TVs).
struct RemoteTarget: Identifiable {
    let deviceId: String?
    var id: String { deviceId ?? "" }
}

/// "Play on": this phone or one of my TVs.
struct RemoteChooser: ViewModifier {
    @EnvironmentObject var model: AppModel
    @ObservedObject private var remote = RemotePhone.shared
    @State private var error: String?

    func body(content: Content) -> some View {
        content
            .confirmationDialog(
                tr("Play on"),
                isPresented: Binding(get: { remote.asking != nil }, set: { if !$0 { remote.asking = nil } }),
                titleVisibility: .visible,
                presenting: remote.asking
            ) { pending in
                Button(tr("This phone")) {
                    remote.asking = nil
                    PlayerPresenter.shared.play(pending.request, core: model.core, onClose: pending.onClose)
                }
                ForEach(remote.devices, id: \.id) { tv in
                    Button(tv.name) {
                        remote.asking = nil
                        Task { await playOn(tv.id, pending.request) }
                    }
                }
                Button(tr("Cancel"), role: .cancel) { remote.asking = nil }
            }
            .alert(error ?? "", isPresented: Binding(get: { error != nil }, set: { if !$0 { error = nil } })) {
                Button(tr("Close"), role: .cancel) { error = nil }
            }
            .sheet(item: $remote.remote) { target in
                NavigationStack { RemoteView(deviceId: target.deviceId) }
                    .environmentObject(model)
                    .preferredColorScheme(.dark)
            }
    }

    @MainActor
    private func playOn(_ device: String, _ r: PlayRequest) async {
        // What the button said: from the start, a given point, or the resume point.
        let position = r.fromStart ? 0 : Int64(r.startMs ?? r.item.user.positionMs)
        do {
            try await model.core.remotePlay(deviceId: device, accountId: r.account, itemId: r.item.id, positionMs: position)
            remote.remote = RemoteTarget(deviceId: device)
        } catch {
            self.error = message(error)
        }
    }
}

extension View {
    func remoteChooser() -> some View { modifier(RemoteChooser()) }
}

/// The mini remote: what the TV plays, where it is, pause, jumps, tracks and stop. Follows the
/// TV's reports (a long poll).
struct RemoteView: View {
    @EnvironmentObject var model: AppModel
    @ObservedObject private var remote = RemotePhone.shared
    @Environment(\.dismiss) private var dismiss
    let deviceId: String?
    @State private var picked: String?

    var body: some View {
        Group {
            if let id = deviceId ?? picked ?? (remote.devices.count == 1 ? remote.devices.first?.id : nil) {
                RemoteControls(deviceId: id, name: remote.devices.first { $0.id == id }?.name ?? tr("TV"))
            } else {
                List {
                    if remote.devices.isEmpty {
                        Text(tr("No TV here. Open AlwyWatch on the TV, with this profile, and it shows here."))
                            .foregroundStyle(Palette.muted)
                    }
                    ForEach(remote.devices, id: \.id) { tv in
                        Button { picked = tv.id } label: {
                            Label {
                                VStack(alignment: .leading) {
                                    Text(tv.name)
                                    Text(tv.title.isEmpty ? tr("Nothing playing") : tv.title)
                                        .font(.caption).foregroundStyle(Palette.muted)
                                }
                            } icon: { Image(systemName: "tv") }
                        }
                    }
                }
                .navigationTitle(tr("Play on the TV"))
            }
        }
        .toolbar {
            ToolbarItem(placement: .confirmationAction) { Button(tr("Close")) { dismiss() } }
        }
        .task { await remote.refresh(model.core) }
    }
}

private struct RemoteControls: View {
    @EnvironmentObject var model: AppModel
    let deviceId: String
    let name: String
    @State private var state: RemoteState?
    @State private var gone = false
    @State private var now: Int64 = 0
    @State private var dragging: Double?
    @State private var clock = RemoteClock()
    @State private var playing = false
    @StateObject private var volume = VolumeButtons()
    /// Offsets changed here, until the TV reports them (sent once taps stop).
    @State private var subOffset: Int32?
    @State private var audioOffset: Int32?
    @State private var offsetJob: Task<Void, Never>?
    @State private var editing: OffsetKind?
    /// Keys go one after the other, in the order pressed.
    @State private var keyQueue: Task<Void, Never>?

    enum OffsetKind: String, Identifiable {
        case subtitles, audio
        var id: String { rawValue }
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                if gone {
                    Text(tr("This TV isn't there anymore: AlwyWatch was closed on it.")).foregroundStyle(Palette.muted)
                } else if let r = state?.report {
                    if let e = r.error { Text(e).foregroundStyle(Palette.accent) }
                    if r.title.isEmpty && r.keys {
                        // Nothing plays: a remote for the TV's menus, like Google TV's.
                        Text(tr("Nothing playing. Browse the TV from here, or pick a title, then Play and this TV."))
                            .foregroundStyle(Palette.muted)
                        RemoteKeypad { press($0) }
                    } else if r.title.isEmpty {
                        Text(tr("Nothing playing. Pick a title, then Play and this TV.")).foregroundStyle(Palette.muted)
                    } else {
                        playing(r)
                    }
                } else {
                    Text(tr("Connecting…")).foregroundStyle(Palette.muted)
                }
            }
            .padding(16)
        }
        .navigationTitle(name)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: deviceId) { await follow() }
        // The phone's volume buttons: the TV's sound, while this remote is open on a TV that takes keys.
        .onAppear { volume.onPress = { up in press(up ? .volumeUp : .volumeDown) } }
        .onChange(of: state?.report.keys ?? false) { takes in
            if takes { volume.start() } else { volume.stop() }
        }
        .onDisappear { volume.stop() }
        .background(VolumeButtonsView(catcher: volume).frame(width: 1, height: 1).opacity(0.01))
        .sheet(item: $editing) { which in
            OffsetSheet(
                audio: which == .audio,
                ms: (which == .audio ? audioOffset ?? state?.report.audioOffsetMs : subOffset ?? state?.report.subtitleOffsetMs) ?? 0,
                locked: which == .audio && (state?.report.audioOffsetLocked ?? false)
            ) { offset(which == .audio, $0) }
            .presentationDetents([.height(220)])
        }
        .onChange(of: state?.report.subtitleOffsetMs) { v in if v == subOffset { subOffset = nil } }
        .onChange(of: state?.report.audioOffsetMs) { v in if v == audioOffset { audioOffset = nil } }
        .task(id: deviceId) {
            while !Task.isCancelled {
                now = clock.now()
                playing = clock.playing
                try? await Task.sleep(nanoseconds: 200_000_000)
            }
        }
    }

    @ViewBuilder private func playing(_ r: RemoteReport) -> some View {
        let duration = Double(max(r.durationMs, 1))
        HStack(spacing: 16) {
            RemotePoster(serverId: r.serverId, itemId: r.itemId)
            VStack(alignment: .leading, spacing: 4) {
                Text(r.title).font(.title2.weight(.bold))
                if let s = r.subtitle { Text(s).foregroundStyle(Palette.muted) }
                if r.loading { Text(tr("Loading…")).font(.caption).foregroundStyle(Palette.muted) }
            }
        }
        VStack(spacing: 2) {
            Slider(
                value: Binding(get: { dragging ?? min(max(Double(now) / duration, 0), 1) }, set: { dragging = $0 }),
                onEditingChanged: { editing in
                    if !editing, let d = dragging {
                        send(.seek, position: Int64(d * duration))
                        dragging = nil
                    }
                }
            )
            HStack {
                Text(formatTime(UInt64(max(dragging.map { Int64($0 * duration) } ?? now, 0))))
                Spacer()
                Text(formatTime(UInt64(max(r.durationMs, 0))))
            }
            .font(.caption).foregroundStyle(Palette.muted)
        }
        // Previous and next episode: for an episode on a TV that takes them (it reports its
        // offsets), dimmed when there is none; a movie's suggestion too.
        let episodes = r.subtitleOffsetMs != nil && (r.subtitle != nil || r.hasNext)
        HStack(spacing: episodes ? 20 : 28) {
            Spacer()
            if episodes {
                Button { send(.previous) } label: { Image(systemName: "backward.end.fill").font(.title2) }
                    .disabled(!r.hasPrevious).opacity(r.hasPrevious ? 1 : 0.35)
                    .accessibilityLabel(tr("Previous episode"))
            }
            Button { send(.seek, position: max(now - 10000, 0)) } label: { Image(systemName: "gobackward.10").font(.title) }
                .accessibilityLabel(tr("Back 10 seconds"))
            Button { send(playing ? .pause : .resume) } label: {
                Image(systemName: playing ? "pause.circle.fill" : "play.circle.fill").font(.system(size: 64))
            }
            .accessibilityLabel(playing ? tr("Pause") : tr("Play"))
            Button { send(.seek, position: min(now + 30000, r.durationMs)) } label: { Image(systemName: "goforward.30").font(.title) }
                .accessibilityLabel(tr("Forward 30 seconds"))
            if episodes {
                Button { send(.next) } label: { Image(systemName: "forward.end.fill").font(.title2) }
                    .disabled(!r.hasNext).opacity(r.hasNext ? 1 : 0.35)
                    .accessibilityLabel(tr("Next episode"))
            }
            Spacer()
        }
        .foregroundStyle(Palette.onSurface)
        if let label = skipLabel(r.skip) {
            HStack {
                Spacer()
                Button { send(.skip) } label: { Label(label, systemImage: "forward.end") }
                    .buttonStyle(.borderedProminent).tint(Palette.accent).foregroundStyle(.black)
                Spacer()
            }
        }
        if r.audio.count > 1 {
            Menu {
                ForEach(r.audio, id: \.index) { t in
                    Button { send(.audio, index: t.index) } label: {
                        if t.index == r.audioIndex { Label(t.label, systemImage: "checkmark") } else { Text(t.label) }
                    }
                }
            } label: {
                row(tr("Audio"), "speaker.wave.2", "", below: r.audio.first { $0.index == r.audioIndex }?.label)
            }
        }
        Menu {
            Button { send(.subtitles, index: nil) } label: {
                if r.subtitleIndex == nil { Label(tr("Off"), systemImage: "checkmark") } else { Text(tr("Off")) }
            }
            ForEach(r.subtitles, id: \.index) { t in
                Button { send(.subtitles, index: t.index) } label: {
                    if t.index == r.subtitleIndex { Label(t.label, systemImage: "checkmark") } else { Text(t.label) }
                }
            }
        } label: {
            row(tr("Subtitles"), "captions.bubble", "", below: r.subtitles.first { $0.index == r.subtitleIndex }?.label ?? tr("Off"))
        }
        if let ms = subOffset ?? r.subtitleOffsetMs, r.subtitleIndex != nil {
            Button { editing = .subtitles } label: { row(tr("Subtitle offset"), "captions.bubble", offsetLabel(ms)) }
        }
        if let ms = audioOffset ?? r.audioOffsetMs {
            Button { editing = .audio } label: { row(tr("Audio offset"), "speaker.wave.2", offsetLabel(ms)) }
        }
        Button { send(.stop) } label: { row(tr("Stop"), "stop.fill", "") }
    }

    /// [below]: the value under the name (a track's long label no longer squeezes the name).
    private func row(_ title: String, _ icon: String, _ value: String, below: String? = nil) -> some View {
        HStack {
            Label {
                VStack(alignment: .leading, spacing: 2) {
                    Text(title)
                    if let below { Text(below).font(.caption).foregroundStyle(Palette.muted).multilineTextAlignment(.leading) }
                }
            } icon: { Image(systemName: icon) }
            Spacer()
            Text(value).foregroundStyle(Palette.muted).lineLimit(1)
        }
        .padding(14)
        .background(Palette.surfaceHigh, in: RoundedRectangle(cornerRadius: 14))
        .foregroundStyle(Palette.onSurface)
    }

    private func send(_ action: RemoteAction, position: Int64? = nil, index: Int32? = nil) {
        switch action {
        case .pause: clock.acted(playing: false)
        case .resume: clock.acted(playing: true)
        case .seek: clock.acted(position: position)
        default: break
        }
        now = clock.now()
        playing = clock.playing
        Task { try? await model.core.remoteControl(deviceId: deviceId, action: action, positionMs: position, index: index) }
    }

    private func press(_ key: RemoteKey) {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
        let previous = keyQueue
        let core = model.core, id = deviceId
        keyQueue = Task {
            await previous?.value
            try? await core.remoteKey(deviceId: id, key: key)
        }
    }

    private func offset(_ audio: Bool, _ ms: Int32) {
        if audio { audioOffset = ms } else { subOffset = ms }
        offsetJob?.cancel()
        let core = model.core, id = deviceId
        offsetJob = Task { @MainActor in
            try? await Task.sleep(nanoseconds: 300_000_000)
            guard !Task.isCancelled else { return }
            try? await core.remoteOffset(deviceId: id, audio: audio, offsetMs: ms)
            // No report with it (an older TV, a lost command): the TV's value again.
            try? await Task.sleep(nanoseconds: 5_000_000_000)
            guard !Task.isCancelled else { return }
            if audio { audioOffset = nil } else { subOffset = nil }
        }
    }

    @MainActor
    private func follow() async {
        var after: UInt64 = 0
        var failures: UInt64 = 0
        while !Task.isCancelled {
            do {
                let s = try await model.core.remoteState(deviceId: deviceId, after: after)
                clock.take(s)
                state = s
                after = s.version
                gone = false
                failures = 0
            } catch CoreError.NotFound {
                gone = true
                try? await Task.sleep(nanoseconds: 5_000_000_000)
            } catch {
                if Task.isCancelled { break }
                failures += 1
                try? await Task.sleep(nanoseconds: min(failures * 2_000_000_000, 15_000_000_000))
            }
        }
    }
}

/// "Skip intro" for what the TV says Skip skips now (nil: nothing to skip).
private func skipLabel(_ kind: String?) -> String? {
    switch kind {
    case nil: return nil
    case "intro": return tr("Skip intro")
    case "credits": return tr("Skip credits")
    case "recap": return tr("Skip recap")
    case "preview": return tr("Skip preview")
    case "commercial": return tr("Skip ad")
    default: return tr("Skip")
    }
}

/// "+150 ms", "0 ms", "−1.25 s".
private func offsetLabel(_ ms: Int32) -> String {
    let sign = ms > 0 ? "+" : (ms < 0 ? "\u{2212}" : "")
    let a = abs(Int(ms))
    if a < 1000 { return sign + tr("{n} ms", ["n": a]) }
    let f = NumberFormatter()
    f.maximumFractionDigits = 2
    return sign + tr("{n} s", ["n": f.string(from: NSNumber(value: Double(a) / 1000)) ?? ""])
}

/// The poster of what the TV plays (an episode: its show's), when this phone is signed in to
/// the TV's server; nothing otherwise.
private struct RemotePoster: View {
    @EnvironmentObject var model: AppModel
    let serverId: String?
    let itemId: String?
    @State private var found: (account: String, item: Item)?

    var body: some View {
        Group {
            if let found, let ref = found.item.poster {
                ServerImage(account: found.account, itemId: found.item.id, image: ref, width: 88)
                    .frame(width: 88, height: 132)
                    .clipShape(RoundedRectangle(cornerRadius: 8))
            }
        }
        .task(id: "\(serverId ?? "")|\(itemId ?? "")") { await load() }
    }

    @MainActor
    private func load() async {
        guard let serverId, let itemId,
              let account = (try? model.core.accounts())?.first(where: { $0.serverId == serverId })?.id
        else { found = nil; return }
        var item = ((try? model.core.cachedItem(accountId: account, itemId: itemId)) ?? nil)?.item
        if item == nil { item = (try? await model.core.refreshItem(accountId: account, itemId: itemId, force: false))?.item }
        found = item.map { (account, $0) }
    }
}

/// An offset: its value, − and + (50 ms steps) and Reset, like the player's panel.
private struct OffsetSheet: View {
    let audio: Bool
    @State var ms: Int32
    let locked: Bool
    let onChange: (Int32) -> Void

    init(audio: Bool, ms: Int32, locked: Bool, onChange: @escaping (Int32) -> Void) {
        self.audio = audio
        _ms = State(initialValue: ms)
        self.locked = locked
        self.onChange = onChange
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(audio ? tr("Audio offset") : tr("Subtitle offset")).font(.headline)
                Spacer()
                if !locked { Text(offsetLabel(ms)).foregroundStyle(ms == 0 ? Palette.muted : Palette.accent) }
            }
            if !locked {
                HStack(spacing: 10) {
                    step("\u{2212}", -50).accessibilityLabel(tr("Earlier"))
                    step("+", 50).accessibilityLabel(tr("Later"))
                    if ms != 0 {
                        Button(tr("Reset")) { set(0) }.buttonStyle(.bordered)
                    }
                }
            }
            Text(locked
                ? tr("Not available with tunneled playback: turn it off in Settings → Playback")
                : (audio ? tr("+ plays the sound later") : tr("+ shows them later")))
                .font(.caption).foregroundStyle(Palette.muted)
        }
        .padding(20)
        .preferredColorScheme(.dark)
    }

    private func step(_ glyph: String, _ by: Int32) -> some View {
        Button { set(min(max(ms + by, -10_000), 10_000)) } label: {
            Text(glyph).font(.title2).frame(maxWidth: .infinity).padding(.vertical, 6)
        }
        .buttonStyle(.bordered)
    }

    private func set(_ v: Int32) {
        ms = v
        onChange(v)
    }
}

/// The D-pad (arrows around OK), then Back and Home, as on a TV remote.
private struct RemoteKeypad: View {
    let onKey: (RemoteKey) -> Void

    var body: some View {
        VStack(spacing: 28) {
            ZStack {
                Circle().fill(Palette.surface)
                VStack {
                    arrow("chevron.up", tr("Up"), .up)
                    Spacer()
                    arrow("chevron.down", tr("Down"), .down)
                }
                HStack {
                    arrow("chevron.left", tr("Left"), .left)
                    Spacer()
                    arrow("chevron.right", tr("Right"), .right)
                }
                Button { onKey(.ok) } label: {
                    Text(tr("OK")).font(.headline).frame(width: 104, height: 104)
                        .background(Palette.surfaceHigh, in: Circle())
                }
            }
            .frame(width: 264, height: 264)
            HStack(spacing: 48) {
                round("arrow.left", tr("Back"), .back)
                round("house", tr("Home"), .home)
            }
        }
        .frame(maxWidth: .infinity)
        .padding(.top, 8)
        .foregroundStyle(Palette.onSurface)
    }

    private func arrow(_ icon: String, _ label: String, _ key: RemoteKey) -> some View {
        Button { onKey(key) } label: {
            Image(systemName: icon).font(.system(size: 28, weight: .semibold)).frame(width: 80, height: 80).contentShape(Circle())
        }
        .accessibilityLabel(label)
    }

    private func round(_ icon: String, _ label: String, _ key: RemoteKey) -> some View {
        Button { onKey(key) } label: {
            Image(systemName: icon).font(.title2).frame(width: 64, height: 64).background(Palette.surface, in: Circle())
        }
        .accessibilityLabel(label)
    }
}

/// The phone's volume buttons, for the TV while its remote is open. iOS has no API for them:
/// the system volume is watched, each change is a press, and the volume is put back (through a
/// hidden MPVolumeView) so the phone's own sound doesn't move. Mid-level when it starts, so
/// presses at the top or bottom still register.
final class VolumeButtons: ObservableObject {
    var onPress: ((Bool) -> Void)?
    fileprivate weak var slider: UISlider?
    private var observation: NSKeyValueObservation?
    private var resting: Float = 0.5
    private var restoring = false

    func start() {
        guard observation == nil else { return }
        let session = AVAudioSession.sharedInstance()
        // Active (the volume is only reported then), without stopping music playing on the phone.
        try? session.setCategory(.playback, mode: .moviePlayback, options: [.mixWithOthers])
        try? session.setActive(true)
        resting = min(max(session.outputVolume, 0.1), 0.9)
        observation = session.observe(\.outputVolume, options: [.new]) { [weak self] _, change in
            guard let self, let v = change.newValue else { return }
            DispatchQueue.main.async { self.changed(v) }
        }
    }

    func stop() {
        guard observation != nil else { return }
        observation?.invalidate()
        observation = nil
        // Back to the player's setting (the app sets it at launch).
        let session = AVAudioSession.sharedInstance()
        try? session.setCategory(.playback, mode: .moviePlayback)
        try? session.setActive(false, options: .notifyOthersOnDeactivation)
    }

    private func changed(_ v: Float) {
        if restoring {
            restoring = false
            return
        }
        if abs(v - resting) < 0.001 { return }
        onPress?(v > resting)
        restoring = true
        slider?.setValue(resting, animated: false)
        slider?.sendActions(for: .touchUpInside)
    }
}

/// Hosts the hidden MPVolumeView whose slider sets the volume back (and keeps iOS's volume
/// overlay from showing while the remote takes the buttons).
private struct VolumeButtonsView: UIViewRepresentable {
    let catcher: VolumeButtons

    func makeUIView(context: Context) -> MPVolumeView {
        let v = MPVolumeView(frame: CGRect(x: -100, y: -100, width: 10, height: 10))
        catcher.slider = v.subviews.compactMap { $0 as? UISlider }.first
        return v
    }

    func updateUIView(_ v: MPVolumeView, context: Context) {
        if catcher.slider == nil { catcher.slider = v.subviews.compactMap { $0 as? UISlider }.first }
    }
}

/// Where the TV is, here: a local clock set by each report and moved on while the TV plays
/// (smooth between reports), and moved at once by this phone's buttons. Reports the TV sent
/// before the last button press are stale for the position and play state.
final class RemoteClock {
    private var base: Int64 = 0
    private var baseAt: TimeInterval = 0
    private var duration: Int64 = 0
    private var receivedAt: TimeInterval = 0
    private var serverNow: Int64 = 0
    private var actedAt = Int64.min
    private(set) var playing = false

    private func mono() -> TimeInterval { ProcessInfo.processInfo.systemUptime }

    func take(_ s: RemoteState) {
        let t = mono()
        serverNow = s.nowMs
        receivedAt = t
        duration = s.report.durationMs
        guard s.atMs >= actedAt else { return }
        base = remotePositionNow(state: s)
        baseAt = t
        playing = s.report.playing && !s.report.loading
    }

    func now() -> Int64 {
        let p = playing ? base + Int64((mono() - baseAt) * 1000) : base
        return duration > 0 ? min(max(p, 0), duration) : max(p, 0)
    }

    func acted(playing: Bool? = nil, position: Int64? = nil) {
        base = position ?? now()
        baseAt = mono()
        if let playing { self.playing = playing }
        actedAt = serverNow + Int64((mono() - receivedAt) * 1000) + 250
    }
}
