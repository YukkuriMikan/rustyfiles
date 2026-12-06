import AppKit

/// Asking for a star and a coffee, as the Windows app does (installer.rs star_due / donate_due,
/// donate.rs): a one-time "star it on GitHub" strip after a week and 30 starts, then now and
/// then a note from the author asking for a coffee, after two weeks and 40 starts and again some
/// weeks after each answer, until turned off. Settings › About has both links all the time.
@MainActor
enum Support {
    static let repo = URL(string: "https://github.com/gelenmedya/rustyfiles")!
    static let donate = URL(string: "https://www.buymeacoffee.com/ozerguzel")!
    static let issues = URL(string: "https://github.com/gelenmedya/rustyfiles/issues/new")!
    static let releases = URL(string: "https://github.com/gelenmedya/rustyfiles/releases")!

    private static var d: UserDefaults { .standard }
    private static let day: Double = 24 * 3600

    private static func changed() {
        NotificationCenter.default.post(name: .rfSettingsChanged, object: nil, userInfo: ["key": "support"])
    }

    static var firstStart: Double { d.double(forKey: "firstStart") }
    static var starts: Int { d.integer(forKey: "starts") }

    /// Counted at each start of the app (not for the self-test or other development runs).
    static func countStart() {
        let env = ProcessInfo.processInfo.environment
        guard env["RF_SELFTEST"] == nil, env["RF_SNAPSHOT"] == nil, env["RF_NOFERRY"] == nil else { return }
        if firstStart == 0 { d.set(Date().timeIntervalSince1970, forKey: "firstStart") }
        d.set(starts + 1, forKey: "starts")
    }

    static func starDue(now: Double = Date().timeIntervalSince1970) -> Bool {
        !d.bool(forKey: "starAsked") && firstStart > 0 && starts >= 30 && now - firstStart >= 7 * day
    }

    /// Never on the same day as the star strip.
    static func donateDue(now: Double = Date().timeIntervalSince1970) -> Bool {
        if d.bool(forKey: "donateNever") || starDue(now: now) || firstStart == 0 || starts < 40 { return false }
        return now >= max(firstStart + 14 * day, d.double(forKey: "donateNext"))
    }

    static func starAnswered(star: Bool) {
        if star { NSWorkspace.shared.open(repo) }
        d.set(true, forKey: "starAsked")
        changed()
    }

    enum Answer { case coffee, later, never }

    /// How long the strip stays away after an answer: longer after a coffee than after "later".
    static func donateAnswered(_ a: Answer) {
        switch a {
        case .coffee:
            NSWorkspace.shared.open(donate)
            d.set(Date().timeIntervalSince1970 + 120 * day, forKey: "donateNext")
        case .later:
            d.set(Date().timeIntervalSince1970 + 30 * day, forKey: "donateNext")
        case .never:
            d.set(true, forKey: "donateNever")
        }
        if a != .never { d.set(d.integer(forKey: "donateSeen") + 1, forKey: "donateSeen") }
        changed()
    }

    /// Every message the coffee strip can show, in order; each answer moves to the next.
    static func messages(starts n: Int) -> [String] {
        [
            String(localized: "Hi, I'm Özer. I build rustyfiles on my own, in my free time. If it helps you, would you buy me a coffee?"),
            String(localized: "You have opened rustyfiles \(n) times, so it must be useful to you. With a coffee, the next feature comes a little sooner."),
            String(localized: "rustyfiles is free, without ads and open source, and it will stay that way. It lives on small support from people who use it, like you."),
            String(localized: "Behind this file manager there is one person and a lot of coffee. I'd be very happy if one cup came from you."),
            String(localized: "Thank you for using it. If you'd like to help keep the project going, even a small donation means a lot."),
        ]
    }

    static var message: String {
        let all = messages(starts: starts)
        return all[d.integer(forKey: "donateSeen") % all.count]
    }

    /// What the strip at the bottom of a window shows now, if anything.
    static var strip: SupportStrip.Kind? {
        starDue() ? .star : donateDue() ? .coffee : nil
    }
}

/// The strip at the bottom of a browser window: the star question or the coffee note, with its buttons.
@MainActor
final class SupportStrip: FlippedView {
    static let height: CGFloat = 30

    enum Kind { case star, coffee }

    var kind: Kind? {
        didSet { if kind != oldValue { rebuild() } }
    }

    private let icon = NSImageView()
    private let label = NSTextField(labelWithString: "")
    private var buttons: [NSButton] = []

    override init(frame: NSRect) {
        super.init(frame: frame)
        label.font = Metrics.textXs
        label.lineBreakMode = .byTruncatingTail
        label.cell?.truncatesLastVisibleLine = true
        label.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        icon.imageScaling = .scaleProportionallyUpOrDown
        addSubview(icon)
        addSubview(label)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    private func button(_ title: String, primary: Bool, _ action: @escaping () -> Void) -> NSButton {
        let b = ClosureButton(title: title, action: action)
        b.bezelStyle = .inline
        b.isBordered = false
        b.font = Metrics.textXs
        b.contentTintColor = primary ? Palette.of(self).accent : Palette.of(self).textSecondary
        b.sizeToFit()
        return b
    }

    private func rebuild() {
        buttons.forEach { $0.removeFromSuperview() }
        buttons = []
        switch kind {
        case .star:
            icon.image = Icons.menu("star")
            label.stringValue = String(localized: "Is rustyfiles useful to you? A star on GitHub helps others find it too.")
            buttons = [
                button(String(localized: "Star"), primary: true) { Support.starAnswered(star: true) },
                button(String(localized: "Don't show again"), primary: false) { Support.starAnswered(star: false) },
            ]
        case .coffee:
            icon.image = Icons.menu("coffee")
            label.stringValue = Support.message
            buttons = [
                button(String(localized: "Buy me a coffee"), primary: true) { Support.donateAnswered(.coffee) },
                button(String(localized: "Later"), primary: false) { Support.donateAnswered(.later) },
                button(String(localized: "Don't show again"), primary: false) { Support.donateAnswered(.never) },
            ]
        case nil:
            break
        }
        label.toolTip = label.stringValue
        buttons.forEach(addSubview)
        needsLayout = true
        needsDisplay = true
    }

    override func layout() {
        super.layout()
        let p = Palette.of(self)
        icon.contentTintColor = p.accent
        label.textColor = p.textSecondary
        var x = bounds.width - 8
        for b in buttons.reversed() {
            let w = b.fittingSize.width + 12
            x -= w
            b.frame = NSRect(x: x, y: (bounds.height - 22) / 2, width: w, height: 22)
            x -= 2
        }
        icon.frame = NSRect(x: 12, y: (bounds.height - 14) / 2, width: 14, height: 14)
        let h = label.fittingSize.height
        label.frame = NSRect(x: 34, y: (bounds.height - h) / 2, width: max(0, x - 34 - 8), height: h)
    }

    override func draw(_ dirtyRect: NSRect) {
        let p = Palette.of(self)
        p.divider.setFill()
        NSRect(x: 0, y: 0, width: bounds.width, height: 1).fill()
    }
}
