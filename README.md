# nvup - Update NVIDIA drivers without the NVIDIA App

**[English](#english)** | **[日本語](#日本語)**

[![Release](https://img.shields.io/github/v/release/SEKITEI810/nvup)](https://github.com/SEKITEI810/nvup/releases)
[![CI](https://github.com/SEKITEI810/nvup/actions/workflows/ci.yml/badge.svg)](https://github.com/SEKITEI810/nvup/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platform: Windows 10/11](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6)
![Rust](https://img.shields.io/badge/Rust-no%20crates-orange)

A lightweight, portable NVIDIA GeForce driver updater for Windows 10 and 11. nvup downloads the official Game Ready or Studio driver from NVIDIA and installs only the display driver, silently. No NVIDIA App, no GeForce Experience, no account, no bloat. One 430 KB .exe with a GUI, a system tray resident with update notifications, and a CLI.

<p align="center">
  <img src="docs/gui.png" alt="nvup GUI in English showing GeForce RTX 3060 Ti driver 621.47 up to date" width="49%">
  <img src="docs/gui-ja.png" alt="nvupのGUI（日本語）。GeForce RTX 3060 Tiのドライバー621.47が最新版" width="49%">
</p>

---

## English

Update your NVIDIA GeForce driver on Windows 10 or 11 without installing the NVIDIA App or GeForce Experience.

nvup is a single portable .exe (about 430 KB) written in Rust with no third-party crates. It has a small GUI with a Windows 7 Aero look, a system tray resident that checks for new drivers and notifies you, and a CLI for scripting and automation. The UI speaks 20 languages and follows your Windows display language.

### Features

- Driver-only install: only the `Display.Driver` component, using NVIDIA's documented silent switch. The NVIDIA App is never installed
- Game Ready and Studio drivers, WHQL releases only, beta versions excluded
- Official downloads only, from `*.download.nvidia.com`, with Authenticode signature verification before anything runs
- System tray resident with balloon notifications when a new driver is released, once per version
- GUI with download progress, plus a CLI with JSON output and exit codes for scripts
- Clean install, HD Audio, and PhysX options
- Portable single .exe, with an optional installer. No account, no telemetry
- 20 UI languages with automatic detection

### Why

The NVIDIA App is fine if you want it. If you only want the driver, it is a lot of extra software. nvup downloads the official driver package from NVIDIA, checks the Authenticode signature, and installs only the `Display.Driver` component with NVIDIA's documented silent switch:

```
setup.exe -s -n Display.Driver
```

The NVIDIA App and GeForce Experience never get installed. Existing HD Audio and PhysX components stay as they are unless you ask to update them too.

### Quick start

Download `nvup-0.8.0-setup.exe` from Releases for the installer (per-user, no admin rights needed, optional tray autostart), or `nvup.exe` for the portable version. Double-clicking works: it checks for an update and asks before installing.

For the tray resident and GUI:

```
nvup --install-tray
```

This copies nvup to `%LOCALAPPDATA%\Programs\nvup\`, adds a Start Menu shortcut, and starts it at logon through Task Scheduler. It checks 10 seconds after start and then every 6 hours. When a new driver shows up you get a balloon notification, once per version. Left-click the tray icon for the GUI, right-click for the menu. `nvup --remove-tray` undoes all of it.

The GUI shows your GPU, the current and latest versions, and buttons for checking, updating, and opening the release details. Checkboxes cover Studio drivers, clean install, HD Audio, and PhysX. Closing the window keeps the tray resident running.

### CLI

```
nvup                 Check for an update; ask before installing
nvup --check         Check only (exit code 2 if an update exists)
nvup --yes           Update without the confirmation prompt
nvup --studio        Target the Studio driver (default: Game Ready)
nvup --clean         Clean install (resets NVIDIA settings)
nvup --with-hdaudio  Also install the HD Audio component
nvup --with-physx    Also install the PhysX component
nvup --download-only Download and verify the signature only
nvup --force         Reinstall even if already on the latest version
nvup --keep          Keep the installer after installing
nvup --json          Print the --check result as JSON
nvup --notify        Toast notification if an update exists (once per version)
nvup --install-task  Register a task running --notify daily 12:00 and at logon
nvup --remove-task   Remove that task
nvup --test-notification  Show a test notification
nvup --tray          Stay in the system tray (check every 6 hours)
nvup --gui           Open the GUI window (also starts the tray resident)
nvup --install-tray  Register autostart and start the tray resident now
nvup --remove-tray   Remove the tray resident and autostart
nvup --gpu <name>    Override the GPU name (e.g. "RTX 3060 Ti")
nvup --current <ver> Override the current version (e.g. 621.01)
nvup --lang <code>   UI language (default: auto-detect)
nvup --help / --version
```

Exit codes: 0 = up to date or done, 1 = error, 2 = update available (`--check`), 3 = done, reboot required.

### Languages

Japanese, English, Simplified Chinese, Traditional Chinese, Korean, Spanish, Portuguese, French, German, Italian, Russian, Ukrainian, Arabic, Hindi, Indonesian, Turkish, Polish, Dutch, Vietnamese, and Thai.

The language follows your Windows display language. Override it with `--lang ko` or the `NVUP_LANG` environment variable. Japanese and English are written by hand. The other 18 are machine translated (`gen_i18n.py` regenerates the table), so wording may be rough in places. Corrections are welcome. `--help` is available in Japanese and English.

### How it works

1. Reads the GPU name and installed driver version from `nvidia-smi`, falling back to WMI (`Win32_VideoController`).
2. Resolves the GPU name to NVIDIA catalogue IDs using the same lookup endpoint the nvidia.com driver search uses.
3. Asks NVIDIA's AjaxDriverService for the newest WHQL Game Ready or Studio driver. Beta releases are excluded.
4. Downloads the package from `*.download.nvidia.com` with the `curl.exe` that ships with Windows. Other hosts are refused.
5. Verifies the Authenticode signature is valid and issued to NVIDIA. A bad signature deletes the file and stops.
6. Extracts the package with `tar.exe` and installs only the requested components, silently.

Only the install step elevates through UAC. Checking and downloading run with normal rights. The installer lands in `Downloads\NVIDIA\` and is deleted after a successful install (`--keep` keeps it). Installer logs go to `%TEMP%\nvup-logs\`.

### Notes

- GeForce cards (RTX, GTX, TITAN) are the target. Quadro and RTX PRO cards may resolve through the catalogue fallback, but that path is untested.
- Laptop GPUs sometimes do better with the OEM driver. nvup installs NVIDIA's generic one.
- A clean install resets NVIDIA settings. Check your refresh rate and G-Sync settings afterwards.
- The .exe is unsigned, so SmartScreen or your antivirus may warn on first run.

### Building

```
cargo build --release --target x86_64-pc-windows-gnu
```

You need the MinGW-w64 linker and `windres` on PATH for the icon resource. Without `windres` the build still works, just without the embedded icon.

`./build-release.sh` makes the smaller release build (build-std with `optimize_for_size` and immediate-abort panic). It needs the `rust-src` component.

Tests: `cargo test`. On a machine without an NVIDIA GPU you can still exercise the check path:

```
nvup --check --gpu "NVIDIA GeForce RTX 3060 Ti" --current 621.01
```

### FAQ

**How do I update my NVIDIA driver without the NVIDIA App?**
Run `nvup`. It detects your GeForce GPU, asks NVIDIA for the latest Game Ready driver, downloads the official package, verifies the signature, and installs only the display driver. The NVIDIA App and GeForce Experience are not installed.

**Can I get driver update notifications without GeForce Experience?**
Yes. `nvup --install-tray` keeps a small tray resident that checks every 6 hours and shows a balloon notification when a new driver is released.

**Is nvup safe?**
Downloads are accepted only from NVIDIA's own servers, and the Authenticode signature must be valid and issued to NVIDIA before the installer runs. The source is open and the binary has no third-party dependencies.

**Game Ready or Studio driver?**
Game Ready is the default. Add `--studio` or tick Studio in the GUI for the Studio driver.

**How do I check the latest NVIDIA driver version from the command line?**
`nvup --check` prints your GPU, the installed version, and the latest version. It exits with code 2 when an update is available, and `--json` gives machine-readable output.

**Does it support clean install?**
Yes, `--clean` or the Clean checkbox. It resets NVIDIA settings, so check your refresh rate and G-Sync settings afterwards.

### License

MIT. See [LICENSE](LICENSE).

nvup is not affiliated with NVIDIA. NVIDIA, GeForce, and related names belong to NVIDIA Corporation.

---

## 日本語

NVIDIA AppなしでGeForceドライバーを更新できる、Windows 10/11向けの軽量ドライバーアップデーターです。NVIDIA公式のGame Ready／Studioドライバーをダウンロードし、ディスプレイドライバーだけをサイレントインストールします。GeForce Experienceもアカウントも不要です。Rust製で外部クレートはなく、単一exe（約430KB）で動作します。Windows 7 Aero風のGUI、新版を通知するトレイ常駐、CLIを備えています。UIは20言語に対応し、Windowsの表示言語に追従します。

### 特徴

- ドライバー本体だけをインストールします。NVIDIA AppもGeForce Experienceも入りません
- Game Ready／Studioの両方に対応しています。WHQL版のみを対象とし、ベータ版は除外します
- ダウンロード先はNVIDIA公式（`*.download.nvidia.com`）のみです。実行前にAuthenticode署名を検証します
- トレイ常駐が6時間ごとにチェックし、新版が出たらバルーン通知します（同じ版は1回だけです）
- GUIにはダウンロード進捗が表示されます。CLIはJSON出力と終了コードでスクリプト連携が可能です
- クリーンインストール、HD Audio、PhysXのオプションがあります
- ポータブルな単一exeです。インストーラー版も用意しています。アカウントもテレメトリもありません
- UIは20言語で、Windowsの表示言語から自動判定します

### 使い方

```
nvup                 更新を確認して、新しければ確認してからインストール
nvup --check         確認のみ。更新があれば終了コード2
nvup --yes           確認なしで更新
nvup --studio        Studioドライバーを対象にする
nvup --clean         クリーンインストール（設定が初期化されます）
nvup --with-hdaudio  HD Audioもインストール
nvup --with-physx    PhysXもインストール
nvup --download-only ダウンロードと署名検証のみ
nvup --force         同じ版でも再インストール
nvup --json          --check の結果をJSONで出力
nvup --notify        更新があればトースト通知（同じ版は1回だけ）
nvup --install-task  毎日12:00とログオン時に --notify するタスクを登録
nvup --remove-task   そのタスクを削除
nvup --test-notification  テスト通知
nvup --tray          タスクトレイに常駐
nvup --gui           GUIウィンドウを開く
nvup --install-tray  常駐を自動起動に登録して開始
nvup --remove-tray   常駐と自動起動を解除
nvup --lang <コード> UI言語を指定（既定: 自動判定）
```

ダブルクリックでも動作します。更新がある場合は y/N で確認します。

`--install-tray` を一度実行すると、nvup本体が `%LOCALAPPDATA%\Programs\nvup\` に配置され、タスクトレイ（通知領域）に常駐するようになります。ログオン時にタスクスケジューラ経由で自動起動し（conhost --headless 経由のためコンソールは表示されません）、起動10秒後と以後6時間ごとに更新をチェックします。新しいドライバーが出ている場合はバルーン通知が表示され、クリックすると更新用のコンソールが開きます。同じバージョンでは1回だけ通知します。

スタートメニューにも「nvup」が追加されます。開くとGUIウィンドウが表示され、GPU名、現在の版と最新版、状態が一目で分かります。「チェック」「アップデートする」「リリース詳細」のボタンと、Studio／クリーン／HD Audio／PhysXのチェックボックス、ダウンロード進捗バーとログを備えています。更新はGUIの中で完結します（UACの許可のみ必要です）。ウィンドウを閉じてもトレイ常駐は続きます。

トレイアイコンは緑の丸に白いNで、左クリックでGUIが開きます。右クリックでは「開く」「今すぐチェック」「アップデートする」「リリース詳細を開く」「終了」を選べます。アイコンにマウスを乗せると現在の版と最新版が表示されます。Windowsの仕様で、最初は「^」の隠れたアイコン側に入ることがあります。常に見たい場合はタスクバー設定でピン留めしてください。

常駐をやめる場合は `nvup --remove-tray` を実行してください。常駐なしで通知だけを受け取りたい場合は `--install-task`（毎日12:00とログオン時にチェックしてトースト通知）もありますが、両方を入れると通知が重なるため、`--install-tray` 実行時にタスクの方は削除されます。

### 言語

日本語、英語、簡体字中国語、繁体字中国語、韓国語、スペイン語、ポルトガル語、フランス語、ドイツ語、イタリア語、ロシア語、ウクライナ語、アラビア語、ヒンディー語、インドネシア語、トルコ語、ポーランド語、オランダ語、ベトナム語、タイ語の20言語に対応しています。

Windowsの表示言語で自動判定します。`--lang ko` や環境変数 `NVUP_LANG` で固定することもできます。日本語と英語は手書きで、残り18言語は機械翻訳（`gen_i18n.py` で再生成できます）のため、言い回しが粗い所があります。修正の提案を歓迎します。`--help` は日英のみです。

### 中身

1. `nvidia-smi` でGPU名と現在のドライバー版を読みます。無ければWMIにフォールバックします
2. nvidia.comのドライバー検索が使っているカタログAPIで、GPU名を製品IDに変換します
3. NVIDIAのAjaxDriverServiceに最新版を問い合わせます（Game ReadyはWHQLのみ、ベータ除外）
4. `*.download.nvidia.com` からWindows標準のcurl.exeでダウンロードします
5. Authenticode署名が有効で、発行者がNVIDIAであることを確認します。異なる場合は削除して中止します
6. パッケージをtar.exeで展開し、`setup.exe -s -n Display.Driver` でドライバー本体だけをサイレントインストールします

手順6のスイッチはNVIDIA公式ドキュメントに記載されているもので、Display.Driver以外のコンポーネントは入りません。NVIDIA AppもGeForce Experienceも入りません。既に入っているHD AudioやPhysXはそのまま残ります（更新したい場合のみ `--with-hdaudio` / `--with-physx` を指定してください）。

UACで昇格するのはインストール時だけです。ダウンロードと確認は通常権限で行います。

ダウンロード先は `Downloads\NVIDIA\` です。成功したらインストーラーは削除します（`--keep` で残せます）。失敗した場合は残すので、そのまま手動実行もできます。インストーラーのログは `%TEMP%\nvup-logs\` に保存されます。

### 注意

- 対応はGeForce系（RTX/GTX/TITAN）です。Quadro/RTX PRO系はカタログ検索のフォールバックで拾える場合がありますが、未検証です
- ノートPCではメーカー提供ドライバーの方が合う場合があります。nvupはNVIDIA公式の汎用ドライバーをインストールします
- クリーンインストールはNVIDIAの設定を初期化します。リフレッシュレートやG-Sync設定は、入れ直した後に確認してください
- 未署名exeのため、初回起動時にSmartScreenやNortonが警告を出すことがあります

### ビルド

```
cargo build --release --target x86_64-pc-windows-gnu
```

テストは `cargo test` です。`--gpu` と `--current` を指定すれば、GPUのないマシンでも最新版チェックの経路だけを試せます。

```
nvup --check --gpu "NVIDIA GeForce RTX 3060 Ti" --current 621.01
```

### よくある質問

**NVIDIA Appなしでドライバーを更新するには？**
`nvup` を実行するだけです。GeForce GPUを検出し、NVIDIAに最新版を問い合わせ、公式パッケージをダウンロードして署名を検証し、ディスプレイドライバーだけをインストールします。NVIDIA AppもGeForce Experienceも入りません。

**GeForce Experienceなしで更新通知を受け取れますか？**
受け取れます。`nvup --install-tray` でトレイ常駐が6時間ごとにチェックし、新版が出たらバルーン通知します。

**安全ですか？**
ダウンロード先はNVIDIA公式サーバーのみで、インストーラーを実行する前にAuthenticode署名が有効でNVIDIA発行であることを確認します。ソースは公開されていて、外部依存もありません。

**Game ReadyとStudio、どちらが対象ですか？**
既定はGame Readyです。Studioが欲しい場合は `--studio` かGUIのStudioチェックを使ってください。

**コマンドラインで最新版を確認するには？**
`nvup --check` でGPU名、現在の版、最新版が表示されます。更新があれば終了コード2、`--json` でJSON出力もできます。

**クリーンインストールはできますか？**
できます。`--clean` かGUIのクリーンチェックを使ってください。NVIDIAの設定が初期化されるので、リフレッシュレートやG-Sync設定は入れ直した後に確認してください。

### ライセンス

MITです。[LICENSE](LICENSE) を参照してください。

nvupはNVIDIAとは関係がありません。NVIDIA、GeForce等の名称はNVIDIA Corporationのものです。

### 終了コード

0 = 最新、または更新完了 / 1 = エラー / 2 = 更新あり（`--check` のみ）/ 3 = 更新完了、再起動が必要
