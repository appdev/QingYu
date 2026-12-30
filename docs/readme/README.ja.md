<h1 align="center">QingYu</h1>

<p align="center">
  <b>速くて静かな、あなたのコンピューターに置くノート。</b><br>
  Rust + GPUI でネイティブに描画するノートアプリです。本物のフォルダ、入力するそばから整う Markdown、そしてノートの中のホワイトボード。無料のオープンソースです。
</p>

<p align="center">
  <a href="../../README.md">English</a> · <a href="../../README.zh-CN.md">简体中文</a> · <a href="README.zh-TW.md">繁體中文</a> · 日本語 · <a href="README.ko.md">한국어</a> · <a href="README.es.md">Español</a> · <a href="README.fr.md">Français</a>
</p>

<p align="center">
  <a href="https://github.com/appdev/QingYu/releases/latest"><img src="https://img.shields.io/github/v/release/appdev/QingYu?label=release&color=2f6feb" alt="最新リリース"></a>
  <a href="https://github.com/appdev/QingYu/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/appdev/QingYu/ci.yml?branch=main&event=push&label=CI" alt="CI のステータス"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Windows%20%7C%20Linux-lightgrey" alt="macOS、Windows、Linux">
  <img src="https://img.shields.io/badge/built%20with-Rust%20%2B%20GPUI-dea584?logo=rust" alt="Rust と GPUI で構築">
  <a href="../../LICENSE"><img src="https://img.shields.io/github/license/appdev/QingYu?color=green" alt="MIT ライセンス"></a>
  <img src="https://img.shields.io/badge/status-beta-orange" alt="ベータ版">
</p>

<p align="center">
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-macos-arm64.dmg"><img src="../../docs/images/download-macos.svg" height="56" alt="macOS 版をダウンロード"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-windows-x64-setup.exe"><img src="../../docs/images/download-windows.svg" height="56" alt="Windows 版をダウンロード"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-x86_64.AppImage"><img src="../../docs/images/download-linux.svg" height="56" alt="Linux 版をダウンロード"></a>
</p>

<p align="center">
  <a href="https://qynotes.com/en/"><b>Web サイト</b></a> ·
  <a href="#ダウンロード"><b>ダウンロード</b></a> ·
  <a href="#機能">機能</a> ·
  <a href="#パフォーマンス">パフォーマンス</a> ·
  <a href="../../CONTRIBUTING.md">コントリビュート</a>
</p>

<p align="center">
  <img src="../../docs/images/readme-home.webp" width="100%" alt="ドット絵の草原を背景にした QingYu。左のサイドバーにフォルダが並び、最上位フォルダのページでは各フォルダが画像入りのノートカードの束として表示されています。">
</p>

> [!NOTE]
> QingYu は**ベータ版**で、急速に変化しています。バグを見つけたり、アイデアがあったりしたら、[issue を作成](https://github.com/appdev/QingYu/issues)してください。現在、PR のレビューに割ける時間が限られているため、プルリクエストよりも issue をおすすめします。

## QingYu を選ぶ理由

**📁 ノートはただのファイル。** アカウントもクラウドも不要で、既定ではネットワークに何も送りません（任意のアップデート確認、アプリとコマンドラインツール `quiet` が 1 日 1 回送る匿名の使用回数（アプリを開いた回数などの回数だけで、「設定 › ネットワークとプライバシー › 匿名の使用状況統計」でオフにできます）、ホワイトボードで初めて中国語・日本語・韓国語の手書きフォントが必要になったとき、またはダウンロード可能なドキュメントフォントを選んだときのフォントのダウンロードを除く）。サイドバーのフォルダはどれもディスク上の本物のフォルダで、ノートはそれぞれタイトル名のファイルです。Markdown は `.md`、リッチなドキュメントは `.xml`。iCloud でも Git でも、好きな方法で同期できます。QingYu を使わなくなっても、ファイルはそのまま残ります。

**⚡ ネイティブで、速い。** インターフェース全体を Rust と [GPUI](https://www.gpui.rs/) が GPU で描画します。Electron も WebView も使いません。100 万文字のノートでも、入力は 1 フレームあたり約 5 ms。120 Hz のディスプレイが 1 フレームに使える時間は 8.3 ms です。

**✍️ 書くことと描くことを、ひとつの場所で。** `#`、`-`、`[]`、`>` と打てば Markdown がその場で整います。言葉で足りないときは、ノートにそのままホワイトボードを置けます。リッチなノートは Feishu（Lark）の DocxXML 形式で保存されるので、Feishu や Web ページから貼り付けても構造が保たれます。

## 機能

### 書く

<p align="center">
  <img src="../../docs/images/readme-write.webp" width="100%" alt="QingYu で開いた長いノート。見出し、インラインの数式、イオン濃度の表があります。">
</p>

見出し、リスト、ToDo、引用、コールアウト、段組み、セル結合できる表、シンタックスハイライト付きのコード、LaTeX 数式、画像、ファイル、カバー。書きながら Markdown のショートカットが使え、それ以外は `/` メニューにあります。別のノートをメンションするとリンクになり、相手のノートにはバックリンクが表示されます。データベースは単一選択、日付、数値、数式、ルックアップ、リンクなどのフィールドで記録を管理し、ビューで絞り込み・並べ替え・グループ化ができます。「メモ」列のセルはそれぞれ本物のノートです。「…」メニューには集中モードとタイプライターモードがあり、⌘⇧F で段落フォーカスをオンにでき、「表示」›「拡大」は本文だけを大きくします。

### 描く

<p align="center">
  <img src="../../docs/images/readme-board.webp" width="100%" alt="QingYu のボード。画像や地図が手書きのラベル、ボックス、つながった矢印とともに並んでいます。">
</p>

ボードは Excalidraw から移植したホワイトボードです。図形、つながったままの矢印、フリーハンド、テキスト、付箋、フレーム、画像。ノートの中に置くことも、excalidraw.com で開ける `.excalidraw` ファイルとして保存することもできます。トラックパッドのピンチでズームでき、10,000 個の図形があってもなめらかに動きます。

### 本物のフォルダで整理する

サイドバーはトップレベルのフォルダごとにまとまります。フォルダを開くと、そのページにサブフォルダが中身の見える紙の束として並び、リスト表示では好きな列で並べ替えられます。コンピューター上のどのフォルダも「フォルダを追加」でその場のまま使えます。ノートをフォルダの上でしばらく止めるとフォルダが開き、フォルダの中にさらにフォルダを入れられます。ページやフォルダは別のトップレベルフォルダへも移動でき、移動はいつでも取り消せます。ノートはサイドバーの一番上にピン留めでき、検索アイコンか `⌘ J` ですべてのタイトルと本文を検索、ノート内では検索と置換ができ、正規表現も使えます。削除したノートはまずゴミ箱へ入り、何日残すかは自分で決められます。単独で開いた Markdown ファイルは専用のウインドウでその場で編集できます。

### ノートを連れてくる

「他のアプリから読み込む…」（「ファイル」メニュー）は、このコンピュータにある Obsidian、Logseq、iA Writer、Typora のライブラリと SiYuan のワークスペースを探してコピーします。元のファイルには手を触れません。Obsidian の `[[ウィキリンク]]` もそのまま使え、クリックするとリンク先のノートが開きます。あとからでも、Markdown ファイルやフォルダをフォルダのページに、あるいはサイドバーのフォルダに直接ドラッグできます。ノートは Markdown や PDF に書き出すことも、そのまま印刷することもできます。

### ほかにも

- **バージョン履歴**：ノートは保存のたびにスナップショットを残します（既定で 20 件、最大 30 件）。開くと変更箇所がその場でわかり、ワンクリックで復元でき、名前も付けられます。
- **クイックノート**：macOS では、グローバルショートカット（既定は `⌥ Space`）でどのアプリの上にも小さなノートウィンドウを開けます。
- **見た目**：Craft、Feishu、Notion、Obsidian の 4 つの組み込みスタイルに、それぞれダークモード付き。CSS で自作もできます（[docs/THEMES.md](../../docs/THEMES.md)）。インターフェースとドキュメントのフォントも選べます。
- **キー**：`⌘ /` ですべてのショートカットを表示でき、どれでも割り当てを変えたり消したりできます。Windows と Linux では ⌘ の代わりに Ctrl、⌥ の代わりに Alt を使います。
- **コマンドラインとエージェント**：アプリに同梱のコマンドラインツール `quiet` で、Claude Code や Codex などの AI エージェントがアプリと同じエンジンでライブラリを読み書きできます。「設定 › エージェント」にはエージェントに渡す一文があり、エージェントが自分でセットアップします。macOS ではコマンドラインツールをワンクリックでインストールできます。詳しくは[英語版 README](../../README.md#work-with-agents) へ。
- **言語**：英語、簡体字中国語、繁体字中国語、日本語、韓国語、スペイン語、フランス語、アラビア語、トルコ語。アラビア語は文字がつながり、右から左に表示されます。
- **お掃除**：「設定 › 同期」の各フォルダの ⋯ メニューで、どのノートにも使われなくなった画像やファイルを見つけ、確認してから移動します。
- **アップデート**：新しいバージョンは署名を検証したうえでアプリ内からインストールされます。自動確認はオフにできます。

## ロードマップ

- [x] リッチなドキュメント：見出し、リスト、コールアウト、表、段組み、コード、数式、画像、ファイル
- [x] Markdown ファイルを、その場で開いてそのまま編集
- [x] ボード：手描き風の図やスケッチを、ノートの中にも単独でも
- [x] どのフォルダもその場のまま開き、サイドバーに並べて表示
- [x] Obsidian、Logseq、SiYuan（データベースはデータテーブルに）、Typora、iA Writer、任意の Markdown フォルダからの読み込み
- [x] 執筆モード：集中モード、タイプライターモード、段落フォーカス
- [x] テーマ、ダークモード、9 つの言語
- [x] AI エージェント向けの `quiet` CLI とスキル
- [ ] データベース（進行中）
- [ ] Mermaid 図（進行中）
- [ ] モバイル対応：iPhone、iPad、Android（進行中）
- [ ] デバイス間の同期（進行中）
- [x] ドキュメントのプロパティ
- [ ] Web クリッパー

## ダウンロード

<p align="center">
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-macos-arm64.dmg"><img src="../../docs/images/download-macos.svg" height="56" alt="macOS 版をダウンロード"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-windows-x64-setup.exe"><img src="../../docs/images/download-windows.svg" height="56" alt="Windows 版をダウンロード"></a>
  &nbsp;
  <a href="https://download.qynotes.com/qingyu/latest/QingYu-x86_64.AppImage"><img src="../../docs/images/download-linux.svg" height="56" alt="Linux 版をダウンロード"></a>
</p>

| プラットフォーム | パッケージ | 要件 |
|---|---|---|
| **macOS**（Apple シリコン） | [QingYu-macos-arm64.dmg](https://download.qynotes.com/qingyu/latest/QingYu-macos-arm64.dmg) | macOS 13 以降 |
| **Windows**（x64） | [QingYu-windows-x64-setup.exe](https://download.qynotes.com/qingyu/latest/QingYu-windows-x64-setup.exe) | Windows 10 バージョン 1809 以降 |
| **Linux**（x86_64、試験的） | [QingYu-x86_64.AppImage](https://download.qynotes.com/qingyu/latest/QingYu-x86_64.AppImage) | glibc 2.35 以降（Ubuntu 22.04 以降） |
| **macOS**（Intel） | [QingYu-macos-x86_64.dmg](https://download.qynotes.com/qingyu/latest/QingYu-macos-x86_64.dmg) | macOS 13 以降 |

- **macOS**: Homebrew でのインストールをおすすめします。初回起動時のブロックを自動で解除し、`qingyu` を PATH に追加します:
  ```sh
  brew install --cask appdev/tap/qingyu
  ```
  更新は `brew upgrade --cask qingyu` か、アプリ内のアップデートで。アンインストールは `brew uninstall --cask qingyu` です。手動でインストールする場合は、お使いのチップ用の `.dmg` をダウンロードして開き、アプリを隣の「アプリケーション」へのショートカットにドラッグします。アプリはまだ Apple の公証を受けていないため、初回起動がブロックされたらターミナルで `xattr -dr com.apple.quarantine /Applications/Quiet.app` を一度実行してください。アプリ内アップデートでインストールした版では不要です。Releases ページの `.zip` は同じアプリで、アプリ内アップデートがダウンロードするものです。
- **Windows**: インストーラーを実行します。デフォルトでは現在のユーザーだけにインストールされ、アンインストールしてもノートが削除されることはありません。初回の起動時に SmartScreen が表示された場合は、**詳細情報 → 実行** をクリックしてください。
- **Linux**（試験的）: `chmod +x QingYu-*.AppImage` を実行してから起動します。FUSE がない場合は `--appimage-extract-and-run` を付けてください。AppImage 0.1.10 以降はアプリ内更新に対応します。以前の Linux 版からは一度手動でインストールしてください。現在の対話的なテストは Wayland 上の Omarchy のみです。詳しくは [Linux の説明](../../CONTRIBUTING.md#linux-experimental)を参照してください。

[qynotes.com](https://qynotes.com/en/) からもダウンロードできます。すべてのリリースとその SHA-256 チェックサムは [GitHub Releases](https://github.com/appdev/QingYu/releases) にあります。

初回起動では、書類フォルダの **Quiet Notes** フォルダ（以前のバージョンが作った `Quiet.md` フォルダがあればそれ）がそのまま開き、**Getting started** ガイドが入っています。主な機能を 10 分で紹介するツアーです。既存のノートが上書きされることはありません。ほかのフォルダの追加や他のアプリからの読み込みは、いつでも「ファイル」メニューからできます。

## パフォーマンス

**100 万文字**、549 章の混在したドキュメントで、100 回連続して操作したときのフレームの処理時間：

| 操作 | P50 | P95 |
|---|---:|---:|
| ⌨️ 入力 | **5.06 ms** | 5.78 ms |
| ⌫ Backspace | **4.99 ms** | 5.55 ms |
| 🖱️ スクロール | **2.08 ms** | 4.14 ms |

120 Hz のディスプレイでは、1 フレームに 8.3 ms が与えられます。100 万文字のドキュメントの P95 でも、まだ余裕があります。

| | |
|---|---|
| macOS 版のダウンロード | 約 18 MB |
| Windows 版のインストーラー | 約 14 MB |
| ランタイム | WebView なし、Electron なし、バックグラウンドサービスなし |

<sub>Apple M5 Pro / 48 GiB、macOS 26.5、リリースビルド。測定方法と再現用のスクリプト：[docs/PERFORMANCE.md](../../docs/PERFORMANCE.md)。</sub>

## コントリビューター

QingYu の開発に協力してくださったすべての方に感謝します。issue を歓迎します。現在はプルリクエストよりも issue をおすすめしています。ビルド、テスト、コードの規約については [CONTRIBUTING.md](../../CONTRIBUTING.md) をご覧ください。

## ライセンス

コードは [MIT](../../LICENSE) のもとでライセンスされています。サードパーティーのコード、フォント、アセットは [THIRD_PARTY.md](../../THIRD_PARTY.md) に記載しています。

次のものは MIT ライセンスの対象外で、フォークでは置き換える必要があります。

- `assets/icons/` の 82 個と `assets/editor-icons/` の 24 個の Nucleo アイコンは、Nucleo の商用ライセンスのもとにあります。単独で取り出したり再配布したりしないでください。
- 「Quiet」という名前と、アプリのアイコン。
