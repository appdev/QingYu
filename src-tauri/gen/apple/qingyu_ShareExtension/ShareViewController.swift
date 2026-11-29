import UIKit
import UniformTypeIdentifiers

private struct SharedInboxItem: Encodable {
    let id: String
    let target: String
    let folderId: String?
    let title: String?
    let text: String
    let url: String?
    let createdAt: Int64
}

private struct SharedFolderOption: Decodable {
    let id: String
    let name: String
}

private enum ShareCopy {
    private static var isChinese: Bool {
        Locale.preferredLanguages.first?.lowercased().hasPrefix("zh") == true
    }

    static var sheetTitle: String { isChinese ? "保存到轻羽" : "Save to QingYu" }
    static var cancel: String { isChinese ? "取消" : "Cancel" }
    static var targetMemo: String { isChinese ? "随记" : "Jot" }
    static var targetNote: String { isChinese ? "笔记" : "Note" }
    static var folderLabel: String { isChinese ? "文件夹" : "Folder" }
    static var defaultFolder: String { isChinese ? "笔记库顶层" : "Library Root" }
    static var pickFolder: String { isChinese ? "选择文件夹" : "Choose Folder" }
    static var saveToMemo: String { isChinese ? "保存到随记" : "Save to Jots" }
    static var saveToNote: String { isChinese ? "保存到笔记" : "Save to Notes" }
    static var titlePlaceholder: String { isChinese ? "标题（可选）" : "Title (optional)" }
    static var bodyPlaceholder: String { isChinese ? "补充想法或说明…" : "Add a thought or note…" }
    static var saveFailed: String { isChinese ? "保存失败，请检查 App Group 配置后重试" : "Could not save shared content." }
}

private enum SharePalette {
    static func dynamic(light: UIColor, dark: UIColor) -> UIColor {
        UIColor { traits in traits.userInterfaceStyle == .dark ? dark : light }
    }

    static let surface = dynamic(
        light: UIColor(red: 1, green: 1, blue: 1, alpha: 1),
        dark: UIColor(red: 28 / 255, green: 28 / 255, blue: 30 / 255, alpha: 1)
    )
    static let field = dynamic(
        light: UIColor(red: 242 / 255, green: 234 / 255, blue: 225 / 255, alpha: 1),
        dark: UIColor(red: 54 / 255, green: 50 / 255, blue: 46 / 255, alpha: 1)
    )
    static let ink = dynamic(
        light: UIColor(red: 42 / 255, green: 29 / 255, blue: 16 / 255, alpha: 1),
        dark: UIColor(red: 246 / 255, green: 239 / 255, blue: 231 / 255, alpha: 1)
    )
    static let muted = dynamic(
        light: UIColor(red: 116 / 255, green: 96 / 255, blue: 76 / 255, alpha: 1),
        dark: UIColor(red: 188 / 255, green: 176 / 255, blue: 163 / 255, alpha: 1)
    )
    static let link = dynamic(
        light: UIColor(red: 168 / 255, green: 87 / 255, blue: 0, alpha: 1),
        dark: UIColor(red: 244 / 255, green: 173 / 255, blue: 51 / 255, alpha: 1)
    )
    static let primaryFill = dynamic(
        light: UIColor(red: 187 / 255, green: 91 / 255, blue: 5 / 255, alpha: 1),
        dark: UIColor(red: 1, green: 1, blue: 1, alpha: 1)
    )
    static let primaryInk = dynamic(
        light: UIColor(red: 1, green: 1, blue: 1, alpha: 1),
        dark: UIColor(red: 0, green: 0, blue: 0, alpha: 1)
    )
    static let disabledFill = dynamic(
        light: UIColor(red: 138 / 255, green: 74 / 255, blue: 28 / 255, alpha: 0.13),
        dark: UIColor(red: 1, green: 1, blue: 1, alpha: 0.11)
    )
    static let disabledInk = dynamic(
        light: UIColor(red: 106 / 255, green: 87 / 255, blue: 67 / 255, alpha: 1),
        dark: UIColor(red: 176 / 255, green: 164 / 255, blue: 152 / 255, alpha: 1)
    )
}

final class ShareViewController: UIViewController, UITextViewDelegate {
    private static let inboxDirName = "shared_inbox"
    private static let foldersFileName = "folders.json"
    private static let prefTargetKey = "qingyu_share_default_target"
    private static let prefFolderKey = "qingyu_share_default_folder"
    private static let defaultFolderId = "default"

    private var extractedTitle = ""
    private var extractedText = ""
    private var extractedUrl: String?
    private var selectedTarget = "memo"
    private var folders: [SharedFolderOption] = []
    private var selectedFolderId = ShareViewController.defaultFolderId

    private let headerBar = UIView()
    private let cancelButton = UIButton(type: .system)
    private let sheetTitleLabel = UILabel()
    private let targetControl = UISegmentedControl(items: [ShareCopy.targetMemo, ShareCopy.targetNote])
    private let folderRowButton = UIButton(type: .system)
    private let folderValueLabel = UILabel()
    private let titleField = UITextField()
    private let bodyTextView = UITextView()
    private let bodyPlaceholderLabel = UILabel()
    private let urlContainer = UIView()
    private let urlLabel = UILabel()
    private let saveButton = UIButton(type: .system)
    private let stackView = UIStackView()

    private var appGroupId: String? {
        if let configured = Bundle.main.object(forInfoDictionaryKey: "QingYuAppGroupIdentifier") as? String,
           !configured.isEmpty {
            return configured
        }
        guard let bundleId = Bundle.main.bundleIdentifier else { return nil }
        let hostId = bundleId.hasSuffix(".share") ? String(bundleId.dropLast(".share".count)) : bundleId
        return "group.\(hostId)"
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = SharePalette.surface
        restorePreferencesAndFolders()
        buildUI()
        loadSharedItems()
    }

    private func restorePreferencesAndFolders() {
        let fallback = [SharedFolderOption(id: Self.defaultFolderId, name: ShareCopy.defaultFolder)]
        if let groupId = appGroupId {
            let defaults = UserDefaults(suiteName: groupId)
            if let saved = defaults?.string(forKey: Self.prefTargetKey), saved == "memo" || saved == "note" {
                selectedTarget = saved
            }
            if let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: groupId) {
                let url = container
                    .appendingPathComponent(Self.inboxDirName, isDirectory: true)
                    .appendingPathComponent(Self.foldersFileName)
                if let data = try? Data(contentsOf: url),
                   let decoded = try? JSONDecoder().decode([SharedFolderOption].self, from: data),
                   !decoded.isEmpty {
                    folders = decoded
                } else {
                    folders = fallback
                }
            } else {
                folders = fallback
            }
            if let savedFolder = defaults?.string(forKey: Self.prefFolderKey),
               folders.contains(where: { $0.id == savedFolder }) {
                selectedFolderId = savedFolder
            } else {
                selectedFolderId = folders.first?.id ?? Self.defaultFolderId
            }
        } else {
            folders = fallback
            selectedFolderId = Self.defaultFolderId
        }
    }

    private func buildUI() {
        headerBar.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(headerBar)

        // 顶部取消按钮：对齐 .quiet-button
        cancelButton.translatesAutoresizingMaskIntoConstraints = false
        cancelButton.setTitle(ShareCopy.cancel, for: .normal)
        cancelButton.titleLabel?.font = .systemFont(ofSize: 15, weight: .semibold)
        cancelButton.setTitleColor(SharePalette.muted, for: .normal)
        cancelButton.addTarget(self, action: #selector(handleCancel), for: .touchUpInside)

        sheetTitleLabel.translatesAutoresizingMaskIntoConstraints = false
        sheetTitleLabel.text = ShareCopy.sheetTitle
        sheetTitleLabel.font = .systemFont(ofSize: 17, weight: .semibold)
        sheetTitleLabel.textColor = SharePalette.ink
        sheetTitleLabel.textAlignment = .center

        headerBar.addSubview(cancelButton)
        headerBar.addSubview(sheetTitleLabel)

        stackView.translatesAutoresizingMaskIntoConstraints = false
        stackView.axis = .vertical
        stackView.spacing = 12
        view.addSubview(stackView)

        targetControl.selectedSegmentIndex = selectedTarget == "note" ? 1 : 0
        targetControl.addTarget(self, action: #selector(handleTargetChanged), for: .valueChanged)
        stackView.addArrangedSubview(targetControl)

        // 文件夹选择行（仅笔记模式显示）
        folderRowButton.backgroundColor = SharePalette.field
        folderRowButton.layer.cornerRadius = 14
        folderRowButton.heightAnchor.constraint(equalToConstant: 44).isActive = true
        folderRowButton.addTarget(self, action: #selector(handlePickFolder), for: .touchUpInside)

        let folderTitleLabel = UILabel()
        folderTitleLabel.translatesAutoresizingMaskIntoConstraints = false
        folderTitleLabel.text = ShareCopy.folderLabel
        folderTitleLabel.font = .systemFont(ofSize: 15, weight: .semibold)
        folderTitleLabel.textColor = SharePalette.muted
        folderTitleLabel.isUserInteractionEnabled = false

        folderValueLabel.translatesAutoresizingMaskIntoConstraints = false
        folderValueLabel.font = .systemFont(ofSize: 15, weight: .semibold)
        folderValueLabel.textColor = SharePalette.ink
        folderValueLabel.textAlignment = .right
        folderValueLabel.lineBreakMode = .byTruncatingMiddle
        folderValueLabel.isUserInteractionEnabled = false

        let chevronLabel = UILabel()
        chevronLabel.translatesAutoresizingMaskIntoConstraints = false
        chevronLabel.text = "▾"
        chevronLabel.font = .systemFont(ofSize: 14)
        chevronLabel.textColor = SharePalette.muted
        chevronLabel.isUserInteractionEnabled = false

        folderRowButton.addSubview(folderTitleLabel)
        folderRowButton.addSubview(folderValueLabel)
        folderRowButton.addSubview(chevronLabel)
        NSLayoutConstraint.activate([
            folderTitleLabel.leadingAnchor.constraint(equalTo: folderRowButton.leadingAnchor, constant: 14),
            folderTitleLabel.centerYAnchor.constraint(equalTo: folderRowButton.centerYAnchor),

            chevronLabel.trailingAnchor.constraint(equalTo: folderRowButton.trailingAnchor, constant: -14),
            chevronLabel.centerYAnchor.constraint(equalTo: folderRowButton.centerYAnchor),

            folderValueLabel.leadingAnchor.constraint(greaterThanOrEqualTo: folderTitleLabel.trailingAnchor, constant: 12),
            folderValueLabel.trailingAnchor.constraint(equalTo: chevronLabel.leadingAnchor, constant: -6),
            folderValueLabel.centerYAnchor.constraint(equalTo: folderRowButton.centerYAnchor),
        ])
        stackView.addArrangedSubview(folderRowButton)

        titleField.placeholder = ShareCopy.titlePlaceholder
        titleField.font = .systemFont(ofSize: 15, weight: .semibold)
        titleField.textColor = SharePalette.ink
        titleField.backgroundColor = SharePalette.field
        titleField.layer.cornerRadius = 14
        titleField.leftView = UIView(frame: CGRect(x: 0, y: 0, width: 14, height: 1))
        titleField.leftViewMode = .always
        titleField.rightView = UIView(frame: CGRect(x: 0, y: 0, width: 14, height: 1))
        titleField.rightViewMode = .always
        titleField.addTarget(self, action: #selector(handleTitleChanged), for: .editingChanged)
        titleField.heightAnchor.constraint(equalToConstant: 44).isActive = true
        stackView.addArrangedSubview(titleField)

        let bodyContainer = UIView()
        bodyContainer.backgroundColor = SharePalette.field
        bodyContainer.layer.cornerRadius = 14

        bodyTextView.translatesAutoresizingMaskIntoConstraints = false
        bodyTextView.backgroundColor = .clear
        bodyTextView.font = .systemFont(ofSize: 15)
        bodyTextView.textColor = SharePalette.ink
        bodyTextView.textContainerInset = UIEdgeInsets(top: 12, left: 10, bottom: 12, right: 10)
        bodyTextView.delegate = self
        bodyContainer.addSubview(bodyTextView)

        bodyPlaceholderLabel.translatesAutoresizingMaskIntoConstraints = false
        bodyPlaceholderLabel.text = ShareCopy.bodyPlaceholder
        bodyPlaceholderLabel.font = .systemFont(ofSize: 15)
        bodyPlaceholderLabel.textColor = SharePalette.muted
        bodyContainer.addSubview(bodyPlaceholderLabel)

        NSLayoutConstraint.activate([
            bodyTextView.topAnchor.constraint(equalTo: bodyContainer.topAnchor),
            bodyTextView.leadingAnchor.constraint(equalTo: bodyContainer.leadingAnchor),
            bodyTextView.trailingAnchor.constraint(equalTo: bodyContainer.trailingAnchor),
            bodyTextView.bottomAnchor.constraint(equalTo: bodyContainer.bottomAnchor),
            bodyTextView.heightAnchor.constraint(greaterThanOrEqualToConstant: 132),

            bodyPlaceholderLabel.topAnchor.constraint(equalTo: bodyContainer.topAnchor, constant: 12),
            bodyPlaceholderLabel.leadingAnchor.constraint(equalTo: bodyContainer.leadingAnchor, constant: 15),
            bodyPlaceholderLabel.trailingAnchor.constraint(equalTo: bodyContainer.trailingAnchor, constant: -15),
        ])
        stackView.addArrangedSubview(bodyContainer)

        urlContainer.backgroundColor = SharePalette.field
        urlContainer.layer.cornerRadius = 12
        urlContainer.isHidden = true

        urlLabel.translatesAutoresizingMaskIntoConstraints = false
        urlLabel.font = .systemFont(ofSize: 13)
        urlLabel.textColor = SharePalette.link
        urlLabel.lineBreakMode = .byTruncatingMiddle
        urlLabel.numberOfLines = 1
        urlContainer.addSubview(urlLabel)

        NSLayoutConstraint.activate([
            urlLabel.topAnchor.constraint(equalTo: urlContainer.topAnchor, constant: 10),
            urlLabel.bottomAnchor.constraint(equalTo: urlContainer.bottomAnchor, constant: -10),
            urlLabel.leadingAnchor.constraint(equalTo: urlContainer.leadingAnchor, constant: 12),
            urlLabel.trailingAnchor.constraint(equalTo: urlContainer.trailingAnchor, constant: -12),
        ])
        stackView.addArrangedSubview(urlContainer)

        // 底部主操作按钮：对齐 button primary-button button-big button-wide（高 50、圆角 14、字号 17、字重 600）
        saveButton.titleLabel?.font = .systemFont(ofSize: 17, weight: .semibold)
        saveButton.layer.cornerRadius = 14
        saveButton.heightAnchor.constraint(equalToConstant: 50).isActive = true
        saveButton.addTarget(self, action: #selector(handleSave), for: .touchUpInside)
        saveButton.addTarget(self, action: #selector(handlePressDown(_:)), for: .touchDown)
        saveButton.addTarget(self, action: #selector(handlePressUp(_:)), for: [.touchUpInside, .touchUpOutside, .touchCancel])
        stackView.addArrangedSubview(saveButton)

        let guide = view.safeAreaLayoutGuide
        NSLayoutConstraint.activate([
            headerBar.topAnchor.constraint(equalTo: guide.topAnchor, constant: 8),
            headerBar.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 16),
            headerBar.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -16),
            headerBar.heightAnchor.constraint(equalToConstant: 44),

            cancelButton.leadingAnchor.constraint(equalTo: headerBar.leadingAnchor),
            cancelButton.centerYAnchor.constraint(equalTo: headerBar.centerYAnchor),
            cancelButton.heightAnchor.constraint(equalToConstant: 44),

            sheetTitleLabel.centerXAnchor.constraint(equalTo: headerBar.centerXAnchor),
            sheetTitleLabel.centerYAnchor.constraint(equalTo: headerBar.centerYAnchor),

            stackView.topAnchor.constraint(equalTo: headerBar.bottomAnchor, constant: 10),
            stackView.leadingAnchor.constraint(equalTo: guide.leadingAnchor, constant: 16),
            stackView.trailingAnchor.constraint(equalTo: guide.trailingAnchor, constant: -16),
        ])

        updateFolderLabel()
        updateTargetUI()
        updateSaveState()
    }

    private func loadSharedItems() {
        guard let items = extensionContext?.inputItems as? [NSExtensionItem] else { return }
        let group = DispatchGroup()

        for item in items {
            if extractedTitle.isEmpty, let title = item.attributedTitle?.string.trimmingCharacters(in: .whitespacesAndNewlines), !title.isEmpty {
                extractedTitle = title
            }
            if extractedText.isEmpty, let content = item.attributedContentText?.string.trimmingCharacters(in: .whitespacesAndNewlines), !content.isEmpty {
                extractedText = content
            }

            for provider in item.attachments ?? [] {
                if provider.hasItemConformingToTypeIdentifier(UTType.url.identifier) {
                    group.enter()
                    provider.loadItem(forTypeIdentifier: UTType.url.identifier, options: nil) { [weak self] data, _ in
                        defer { group.leave() }
                        let found: URL?
                        if let url = data as? URL {
                            found = url
                        } else if let str = data as? String {
                            found = URL(string: str)
                        } else {
                            found = nil
                        }
                        if let url = found, url.scheme == "http" || url.scheme == "https" {
                            DispatchQueue.main.async {
                                if self?.extractedUrl == nil { self?.extractedUrl = url.absoluteString }
                            }
                        }
                    }
                } else if provider.hasItemConformingToTypeIdentifier(UTType.plainText.identifier) {
                    group.enter()
                    provider.loadItem(forTypeIdentifier: UTType.plainText.identifier, options: nil) { [weak self] data, _ in
                        defer { group.leave() }
                        guard let text = data as? String else { return }
                        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
                        guard !trimmed.isEmpty else { return }
                        DispatchQueue.main.async {
                            if self?.extractedText.isEmpty == true {
                                self?.extractedText = trimmed
                            }
                        }
                    }
                }
            }
        }

        group.notify(queue: .main) { [weak self] in
            self?.applyExtractedPayload()
        }
    }

    private func applyExtractedPayload() {
        if extractedUrl == nil, let detected = findFirstUrl(in: extractedText) {
            extractedUrl = detected
        }
        if let url = extractedUrl, extractedText == url {
            extractedText = ""
        }

        titleField.text = extractedTitle
        bodyTextView.text = extractedText
        if let url = extractedUrl, !url.isEmpty {
            urlLabel.text = url
            urlContainer.isHidden = false
        }
        updatePlaceholder()
        updateSaveState()
    }

    private func findFirstUrl(in text: String) -> String? {
        guard !text.isEmpty,
              let detector = try? NSDataDetector(types: NSTextCheckingResult.CheckingType.link.rawValue) else {
            return nil
        }
        let range = NSRange(text.startIndex..., in: text)
        return detector.firstMatch(in: text, options: [], range: range)?.url?.absoluteString
    }

    private func updateFolderLabel() {
        let current = folders.first(where: { $0.id == selectedFolderId }) ?? folders.first
        folderValueLabel.text = current?.name ?? ShareCopy.defaultFolder
    }

    private func updateTargetUI() {
        let isMemo = selectedTarget == "memo"
        folderRowButton.isHidden = isMemo
        titleField.isHidden = isMemo
        saveButton.setTitle(isMemo ? ShareCopy.saveToMemo : ShareCopy.saveToNote, for: .normal)
    }

    private func updatePlaceholder() {
        bodyPlaceholderLabel.isHidden = !bodyTextView.text.isEmpty
    }

    private func updateSaveState() {
        let hasText = !bodyTextView.text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let hasTitle = !(titleField.text?.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ?? true)
        let hasUrl = !(extractedUrl?.isEmpty ?? true)
        let enabled = hasText || hasTitle || hasUrl
        saveButton.isEnabled = enabled
        saveButton.backgroundColor = enabled ? SharePalette.primaryFill : SharePalette.disabledFill
        saveButton.setTitleColor(enabled ? SharePalette.primaryInk : SharePalette.disabledInk, for: .normal)
    }

    func textViewDidChange(_ textView: UITextView) {
        updatePlaceholder()
        updateSaveState()
    }

    @objc private func handlePressDown(_ sender: UIButton) {
        guard !UIAccessibility.isReduceMotionEnabled else { return }
        UIView.animate(withDuration: 0.12, delay: 0, options: [.curveEaseOut]) {
            sender.transform = CGAffineTransform(scaleX: 0.97, y: 0.97)
        }
    }

    @objc private func handlePressUp(_ sender: UIButton) {
        guard !UIAccessibility.isReduceMotionEnabled else { return }
        UIView.animate(withDuration: 0.12, delay: 0, options: [.curveEaseOut]) {
            sender.transform = .identity
        }
    }

    @objc private func handleTitleChanged() {
        updateSaveState()
    }

    @objc private func handleTargetChanged() {
        selectedTarget = targetControl.selectedSegmentIndex == 1 ? "note" : "memo"
        updateTargetUI()
    }

    @objc private func handlePickFolder() {
        let sheet = UIAlertController(title: ShareCopy.pickFolder, message: nil, preferredStyle: .actionSheet)
        for folder in folders {
            let prefix = folder.id == selectedFolderId ? "✓ " : ""
            sheet.addAction(UIAlertAction(title: "\(prefix)\(folder.name)", style: .default) { [weak self] _ in
                self?.selectedFolderId = folder.id
                self?.updateFolderLabel()
            })
        }
        sheet.addAction(UIAlertAction(title: ShareCopy.cancel, style: .cancel))
        if let popover = sheet.popoverPresentationController {
            popover.sourceView = folderRowButton
            popover.sourceRect = folderRowButton.bounds
        }
        present(sheet, animated: true)
    }

    @objc private func handleCancel() {
        extensionContext?.cancelRequest(withError: NSError(domain: "com.apkdv.qingyu.editor.share", code: 0))
    }

    @objc private func handleSave() {
        let text = bodyTextView.text.trimmingCharacters(in: .whitespacesAndNewlines)
        let title: String?
        if selectedTarget == "note" {
            let edited = titleField.text?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
            title = edited.isEmpty ? nil : edited
        } else {
            title = extractedTitle.isEmpty ? nil : extractedTitle
        }
        guard !text.isEmpty || title != nil || extractedUrl != nil else { return }

        guard let groupId = appGroupId,
              let containerUrl = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: groupId) else {
            showSaveError()
            return
        }

        do {
            let inboxDir = containerUrl.appendingPathComponent(Self.inboxDirName, isDirectory: true)
            try FileManager.default.createDirectory(at: inboxDir, withIntermediateDirectories: true)

            let id = UUID().uuidString
            let now = Int64(Date().timeIntervalSince1970 * 1000)
            let item = SharedInboxItem(
                id: id,
                target: selectedTarget,
                folderId: selectedTarget == "note" ? selectedFolderId : nil,
                title: title,
                text: text,
                url: extractedUrl,
                createdAt: now
            )
            let data = try JSONEncoder().encode(item)
            let tmpUrl = inboxDir.appendingPathComponent("\(now)-\(id).tmp")
            let finalUrl = inboxDir.appendingPathComponent("\(now)-\(id).json")
            try data.write(to: tmpUrl, options: .atomic)
            try FileManager.default.moveItem(at: tmpUrl, to: finalUrl)

            let defaults = UserDefaults(suiteName: groupId)
            defaults?.set(selectedTarget, forKey: Self.prefTargetKey)
            defaults?.set(selectedFolderId, forKey: Self.prefFolderKey)
            UINotificationFeedbackGenerator().notificationOccurred(.success)
            extensionContext?.completeRequest(returningItems: nil)
        } catch {
            showSaveError()
        }
    }

    private func showSaveError() {
        let alert = UIAlertController(title: nil, message: ShareCopy.saveFailed, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default))
        present(alert, animated: true)
    }
}
