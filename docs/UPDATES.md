# Updates and forced updates

`src/update.rs` keeps an installed GPUI build current. Everything it trusts is signed with QingYu's release minisign key (`packaging/update-key.pub`; the encrypted secret key stays on the release machine at `~/.minisign/qingyu.key`, and `QUIET_MD_UPDATE_PUBKEY` can override it at build time).

## GitHub Releases

New downloads use `QingYu-<version>-<platform>`, for example `QingYu-0.2.6-windows-x64-setup.exe`. Releases through v0.2.5 retain their original `quiet-md-` names.

Set the same stable version in the root, `crates/core` and `crates/cli` manifests and commit the updated `Cargo.lock` on `main`. Optional notes go in `docs/releases/X.Y.Z.md`.

In **Actions → Release → Run workflow**, select `main`. Leave the version empty to use the manifests, or enter the matching `X.Y.Z` or `vX.Y.Z`. The default `check` validates the source, version and signing configuration without building. Choose `draft` to review the downloads before publishing in GitHub, or `publish` to go live after all checks pass. Pushing a tag does not start a release. An existing release or draft stops the workflow. Review it in Releases before retrying.

The workflow collects the Windows x64 installer (unsigned), Linux x86_64 archive, AppImage and zsync file, and a signed Android arm64 APK. Each download has a SHA-256 checksum and an entry in `SHA256SUMS`. The app's signed update feed is published separately below.

- Android requires the repository secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS` and `ANDROID_KEY_PASSWORD`. Use the signing identity of the installed app so Android accepts upgrades.
- To include both macOS architectures, set `MACOS_CERTIFICATE_BASE64` (Developer ID Application certificate and private key exported as PKCS#12), `MACOS_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID` and `APPLE_APP_PASSWORD` (app-specific password). Without all five secrets the workflow omits macOS. With them, signing and notarization must succeed for both DMG and ZIP packages.

## Ordinary updates

Desktop clients through v0.2.5 require a `quiet-md-` file name in both the URL and the minisign trusted comment. The publisher keeps a separately signed copy under that name for the shared update manifest. New clients accept either prefix only when the URL and signed name match the same version and platform.

`scripts/publish-downloads.sh <packages…>` uploads the GPUI build over SSH to `45.39.190.241:/srv/qingyu-downloads`, served at `https://download.qynotes.com/qingyu/`. The publisher writes signed packages under `v<version>/` and publishes `latest/update-<platform>.json` last. The app reads the manifest after launch and every 12 hours while automatic checks are on. It accepts HTTPS package URLs (following up to 10 HTTPS redirects) whose file name and minisign signature match the version and platform.

From 0.2.2 on, a newer version downloads in the background as soon as the check finds it, with no progress, dialog or toast. Only once the package has passed every check (size, minisign signature under its own file name, and on macOS the code signature team) does a compact Update pill appear in the window header: beside the sidebar's buttons, or next to the Show sidebar button while the sidebar is hidden. One click saves open documents through the usual quit path and restarts into the new version (macOS: the bundle swap, Quiet.app replacing quiet.md.app; Windows: the files the new installer unpacked ahead of time with `/STAGE=1` (nothing registered) move into the install folder and the uninstaller's entry takes the new version, or, when they cannot (a file held open, no permission, an install that registers something else: `registration` in the install folder, bumped in packaging/windows/quiet-md.iss whenever its registry entries, shortcuts or PATH handling change), the installer runs silently with `/UPDATE=1` as before; Linux: the AppImage replaces itself). If starting the install fails, a toast gives the reason and a link to download the new version from the website.

- Packages are staged per version in the update cache (`updates/<version>/`: the package, its manifest, and the unpacked app: macOS's bundle, Windows' `files/`, which the installer unpacks right after verification, and whose program runs once then so the system's look at a new program is not waited for at the restart). A later launch verifies a staged package again and shows the pill straight away, offline too, without downloading it twice. Each launch removes versions it no longer needs and what copies that are no longer running left behind.
- A failed check or download stays silent and is retried after 10 minutes, then 30 minutes, 1, 3 and 12 hours. A package that fails verification is deleted.
- The automatic check skips metered connections (Low Data Mode or an expensive network on macOS, a metered profile on Windows, NetworkManager's Metered on Linux) and offline ones, without counting a failure.
- With automatic updates off, Settings › About › Check Now does the same once: it downloads quietly (the About row shows the progress) and then shows the pill.

## Fonts

Xiaolai, the board's CJK handwriting font, and the downloadable document fonts are fetched from `https://download.qynotes.com/qingyu/fonts/` when first needed. See [Downloadable fonts](FONTS.md). Publishing packages uploads them first.

## Forced updates

If a released version has a serious problem, publish a fixed version as usual, then publish a policy that makes older copies update.

```sh
DRY_RUN=1 MIN_VERSION=0.1.15 MESSAGE_ZH='0.1.14 可能丢失刚输入的内容，请立即更新。' MESSAGE_EN='0.1.14 can lose text you just typed. Please update now.' scripts/publish-downloads.sh --policy
MIN_VERSION=0.1.15 MESSAGE_ZH='…' MESSAGE_EN='…' scripts/publish-downloads.sh --policy
```

- `MIN_VERSION`: copies older than this must update. `PLATFORM_MIN='windows-x64=0.1.16 macos-arm64=0.1.15'` sets the version for individual platforms (`macos-arm64`, `macos-x86_64`, `windows-x64`, `linux-x86_64`), overriding `MIN_VERSION` for those platforms. The messages are optional. Chinese interfaces (simplified and traditional) show `MESSAGE_ZH`, the others `MESSAGE_EN`, and each falls back to the other.
- The script refuses a policy that asks for more than a platform's `latest/update-<platform>.json` offers. Publish the packages first.
- Running it with neither variable set publishes an empty policy, which clears the forced update. Copies that already downloaded a package keep it as an ordinary update.
- Only copies that include this feature (the release after 0.1.13 and later) read the policy. Older copies never fetch the file.

### Format

`latest/policy.json`:

```json
{
  "policy": "{\"issued\":\"…\",\"message_en\":\"…\",\"message_zh\":\"…\",\"min_version\":\"0.1.15\",\"platforms\":{}}",
  "signature": "untrusted comment: …\n…\ntrusted comment: quiet-md-policy sha256:<hex SHA-256 of the policy string>\n…\n"
}
```

`policy` is the exact UTF-8 text that was signed. The trusted comment names that text by hash, and minisign's global signature covers the comment. So a policy signature fits no other text, a policy cannot pass as a package (whose trusted comment must be the package name), and a package signature cannot pass as a policy. The client ignores unknown fields in the policy, so later versions can add fields.

### What the app does

- It reads the policy 3 seconds after launch and then hourly, only while automatic updates are on (#771): with them off, Quiet does not go online for updates at all, neither for the policy nor for the daily-active ping that rides on it. Copies that cannot update themselves (development builds, Linux distribution packages, a Windows copy without its installer) skip the policy entirely.
- The policy applies only when it verifies against the built-in key and requires a version newer than the running one. A policy that fails verification, is malformed, or asks for a version the manifest does not offer yet forces nothing. The last case is logged (`update policy: requires … but the newest package is …`).
- When it applies, the newest package downloads at once with the usual checks: size, minisign signature under its own file name, and on macOS the code signature team. Once it is verified, every window shows a dialog that cannot be dismissed, with the policy's message and one button: Restart and Update. Keys do not reach the window behind it (Return presses the button). The restart saves open documents through the usual quit path first.
- Until the package is there (offline, a failed download), a banner at the foot of the window says an update is required and the documents stay editable. Retry tries again now, and the app retries by itself every 10 minutes. The last verified policy is cached next to the download folder (`policy.json` in the update cache), so a copy launched offline still shows the banner.
- If the restart fails (no permission to replace the app, for example), the dialog gives way to the banner with the reason. Retry tries the restart again.
- Updates only move forward: the required version must be newer than the running one, and the package must be the manifest's newest version. A library opened by a newer version may not open in an older one, so a policy never asks for a downgrade.

### Testing

The client accepts only the key it was built with, so build a copy with a throwaway key:

```sh
minisign -G -W -p /tmp/t/test.pub -s /tmp/t/test.key
QUIET_MD_UPDATE_PUBKEY="$(tail -1 /tmp/t/test.pub)" cargo build --release --features devtools
```

Serve a folder on `127.0.0.1` containing `latest/update-<platform>.json`, `latest/policy.json` and the package it names, each signed with the test key. On macOS the package is a zip of an ad-hoc signed `quiet.md.app`. Run the app with `QUIET_MD_UPDATE_URL=http://127.0.0.1:<port>/latest`, a temporary `QUIET_MD_HOME` and a temporary `HOME`, so downloads and the cached policy stay out of your own cache folder. To produce `policy.json`, run a copy of `publish-downloads.sh` with `host`, `pub`, `MINISIGN_KEY` and `WRANGLER` pointed at the test server, the test key and a stand-in that copies files instead of uploading them. Rebuild without `QUIET_MD_UPDATE_PUBKEY` afterwards. `tools/perf/update_restart.py` (macOS) and `tools/perf/update_restart_windows.ps1` (Windows; `-Chain` also checks that `/STAGE=1` registers nothing, an installer over the update, the uninstaller and the fallback when a staged file is held open; `QUIET_MD_UPDATE_SWAP=0` makes a copy run the installer instead, as before) do all of this and time 重启以更新 from the click to the new version's first frame, phase by phase (docs/performance/update-restart-2026-12-12.md). The unit tests in `update.rs` cover verification, version comparison and the misconfiguration case (`cargo test --release --bin quiet_md update::tests`).
