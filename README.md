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
- Portable: one .exe, no installer, no account, no telemetry
- 20 UI languages with automatic detection

### Why

The NVIDIA App is fine if you want it. If you only want the driver, it is a lot of extra software. nvup downloads the official driver package from NVIDIA, checks the Authenticode signature, and installs only the `Display.Driver` component with NVIDIA's documented silent switch:

```
setup.exe -s -n Display.Driver
```

The NVIDIA App and GeForce Experience never get installed. Existing HD Audio and PhysX components stay as they are unless you ask to update them too.

### Quick start

Download `nvup.exe` from Releases and run it. Double-clicking works: it checks for an update and asks before installing.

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

NVIDIA AppなしでGeForceドライバーを更新する、Windows 10/11向けの軽量ドライバーアップデーター。NVIDIA公式のGame Ready／Studioドライバーをダウンロードし、ディスプレイドライバーだけをサイレントインストールする。GeForce Experienceもアカウントも不要。Rust製、外部クレートなし、単一exe（約430KB）。Windows 7 Aero風のGUI、新版を通知するトレイ常駐、CLI付き。UIは20言語対応で、Windowsの表示言語に追従する。

### 特徴

- ドライバー本体だけをインストール。NVIDIA AppもGeForce Experienceも入らない
- Game Ready／Studio両対応。WHQL版のみでベータ版は除外
- ダウンロード先はNVIDIA公式（`*.download.nvidia.com`）のみ。実行前にAuthenticode署名を検証
- トレイ常駐が6時間ごとにチェックし、新版が出たらバルーン通知（同じ版は1回だけ）
- GUIはダウンロード進捗付き。CLIはJSON出力と終了コードでスクリプト連携可能
- クリーンインストール、HD Audio、PhysXのオプション
- ポータブルな単一exe。インストーラーもアカウントもテレメトリもなし
- UIは20言語、Windowsの表示言語から自動判定

### 使い方

```
nvup                 更新を確認して、新しければ聞いてからインストール
nvup --check         確認だけ。更新があれば終了コード2
nvup --yes           確認なしで更新
nvup --studio        Studioドライバーを対象にする
nvup --clean         クリーンインストール（設定が初期化される）
nvup --with-hdaudio  HD Audioも入れる
nvup --with-physx    PhysXも入れる
nvup --download-only ダウンロードと署名検証だけ
nvup --force         同じ版でも入れ直す
nvup --json          --check の結果をJSONで出す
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

ダブルクリックでも動く。更新があれば y/N を聞いてくる。

`--install-tray` を一度実行すると、nvup本体を `%LOCALAPPDATA%\Programs\nvup\` に置いて、タスクトレイ（通知領域）に常駐するようになる。ログオン時にタスクスケジューラ経由で自動起動し（conhost --headless 経由なのでコンソールは出ない）、起動10秒後と以後6時間ごとに更新をチェックする。新しいドライバーが出ていたらバルーン通知が出て、クリックすると更新用のコンソールが開く。同じバージョンでは1回しか通知しない。

スタートメニューにも「nvup」が出る。開くとGUIウィンドウが出て、GPU名、現在の版と最新版、状態が一目で分かる。「チェック」「アップデートする」「リリース詳細」のボタンと、Studio／クリーン／HD Audio／PhysXのチェックボックス、ダウンロード進捗バーとログ付き。更新はGUIの中で完結する（UACの許可だけ必要）。ウィンドウを閉じてもトレイ常駐は続く。

トレイアイコンは緑の丸に白いNで、左クリックでGUIが開く。右クリックで「開く」「今すぐチェック」「アップデートする」「リリース詳細を開く」「終了」。アイコンにマウスを乗せると現在の版と最新版が出る。Windowsの仕様で最初は「^」の隠れたアイコン側に入ることがあるので、常に見たい場合はタスクバー設定でピン留めする。

常駐をやめる時は `nvup --remove-tray`。常駐なしで通知だけ欲しい場合は `--install-task`（毎日12:00とログオン時にチェックしてトースト）もあるが、両方入れると通知が重なるので `--install-tray` 実行時にタスクの方は消える。

### 言語

日本語、英語、簡体字中国語、繁体字中国語、韓国語、スペイン語、ポルトガル語、フランス語、ドイツ語、イタリア語、ロシア語、ウクライナ語、アラビア語、ヒンディー語、インドネシア語、トルコ語、ポーランド語、オランダ語、ベトナム語、タイ語の20言語。

Windowsの表示言語で自動判定する。`--lang ko` や環境変数 `NVUP_LANG` で固定もできる。日本語と英語は手書きで、残り18言語は機械翻訳（`gen_i18n.py` で再生成できる）なので、言い回しが粗い所がある。修正歓迎。`--help` は日英のみ。

### 中身

1. `nvidia-smi` でGPU名と現在のドライバー版を読む。無ければWMIに落とす
2. nvidia.comのドライバー検索が使っているカタログAPIで、GPU名を製品IDに変換する
3. NVIDIAのAjaxDriverServiceに最新版を聞く（Game ReadyはWHQLのみ、ベータ除外）
4. `*.download.nvidia.com` からWindows標準のcurl.exeでダウンロードする
5. Authenticode署名が有効で、発行者がNVIDIAであることを確認する。違えば消して中止
6. パッケージをtar.exeで展開し、`setup.exe -s -n Display.Driver` でドライバー本体だけをサイレントインストールする

手順6のスイッチはNVIDIA公式ドキュメントに載っているもので、Display.Driver以外のコンポーネントは入らない。NVIDIA AppもGeForce Experienceも入らない。既に入っているHD AudioやPhysXはそのまま残る（更新したい時だけ `--with-hdaudio` / `--with-physx`）。

インストール時だけUACで昇格する。ダウンロードと確認は通常権限でやる。

ダウンロード先は `Downloads\NVIDIA\`。成功したらインストーラーは消す（`--keep` で残せる）。失敗したら残すので、そのまま手動実行もできる。インストーラーのログは `%TEMP%\nvup-logs\`。

### 注意

- 対応はGeForce系（RTX/GTX/TITAN）。Quadro/RTX PRO系はカタログ検索のフォールバックで拾える場合があるけど未検証
- ノートPCはメーカー提供ドライバーの方が合う場合がある。nvupはNVIDIA公式の汎用ドライバーを入れる
- クリーンインストールはNVIDIAの設定を初期化する。リフレッシュレートやG-Sync設定は入れ直し後に確認すること
- 未署名exeなので、初回起動時にSmartScreenやNortonが警告を出すことがある

### ビルド

```
cargo build --release --target x86_64-pc-windows-gnu
```

テストは `cargo test`。`--gpu` と `--current` を指定すれば、GPUのないマシンでも最新版チェックの経路だけ試せる。

```
nvup --check --gpu "NVIDIA GeForce RTX 3060 Ti" --current 621.01
```

### よくある質問

**NVIDIA Appなしでドライバーを更新するには？**
`nvup` を実行するだけ。GeForce GPUを検出し、NVIDIAに最新版を問い合わせ、公式パッケージをダウンロードして署名を検証し、ディスプレイドライバーだけをインストールする。NVIDIA AppもGeForce Experienceも入らない。

**GeForce Experienceなしで更新通知を受け取れる？**
受け取れる。`nvup --install-tray` でトレイ常駐が6時間ごとにチェックし、新版が出たらバルーン通知する。

**安全なの？**
ダウンロード先はNVIDIA公式サーバーのみで、インストーラーを実行する前にAuthenticode署名が有効でNVIDIA発行であることを確認する。ソースは公開されていて、外部依存もない。

**Game ReadyとStudio、どっち？**
既定はGame Ready。Studioが欲しい場合は `--studio` かGUIのStudioチェック。

**コマンドラインで最新版を確認するには？**
`nvup --check` でGPU名、現在の版、最新版が出る。更新があれば終了コード2、`--json` でJSON出力もできる。

**クリーンインストールはできる？**
できる。`--clean` かGUIのクリーンチェック。NVIDIAの設定が初期化されるので、リフレッシュレートやG-Sync設定は入れ直し後に確認すること。

### ライセンス

MIT。[LICENSE](LICENSE) を参照。

nvupはNVIDIAとは関係がない。NVIDIA、GeForce等の名称はNVIDIA Corporationのもの。

### 終了コード

0 = 最新、または更新完了 / 1 = エラー / 2 = 更新あり（`--check` のみ）/ 3 = 更新完了、再起動が必要
