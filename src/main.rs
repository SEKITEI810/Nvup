//! nvup — NVIDIA driver updater for Windows, without the NVIDIA App.
//!
//! How it works:
//!   1. Detects the GPU and installed driver version via nvidia-smi
//!      (falling back to WMI's Win32_VideoController).
//!   2. Resolves the GPU to NVIDIA's catalogue ids (psid/pfid) using the
//!      same lookup endpoint the nvidia.com driver-search dropdowns call.
//!   3. Asks NVIDIA's AjaxDriverService for the newest WHQL Game Ready
//!      (or Studio) driver and its official download URL.
//!   4. Downloads the package from *.download.nvidia.com with the curl.exe
//!      that ships with Windows, then verifies the Authenticode signature
//!      is valid and issued to NVIDIA before running anything.
//!   5. Installs ONLY the display-driver component, silently:
//!      `setup.exe -s -n Display.Driver`  (NVIDIA's documented switch).
//!      The NVIDIA App / GeForce Experience is never installed.
//!
//! No third-party crates. HTTPS is delegated to Windows' built-in curl.exe
//! so the binary stays a single small .exe with no TLS library bundled.

use std::env;
use std::fs;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
#[cfg(windows)]
use std::os::windows::process::CommandExt;

// ---------------------------------------------------------------------------
// Options
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
struct Opts {
    check_only: bool,
    download_only: bool,
    yes: bool,
    studio: bool,
    clean: bool,
    force: bool,
    keep_installer: bool,
    with_hdaudio: bool,
    with_physx: bool,
    json: bool,
    notify: bool,
    test_notification: bool,
    install_task: bool,
    remove_task: bool,
    tray: bool,
    gui: bool,
    progress_demo: Option<u32>,
    install_tray: bool,
    remove_tray: bool,
    gpu_override: Option<String>,
    current_override: Option<String>,
}

// ---------------------------------------------------------------------------
// i18n: 20 languages. Japanese and English are hand-written at the call
// sites (tr/trf take both); the other 18 come from i18n_table.rs keyed by
// the English string. Auto-detected from the Windows UI language,
// override with --lang <code> or NVUP_LANG. Codes:
//   ja en zh zh-tw ko es pt fr de it ru uk ar hi id tr pl nl vi th
// ---------------------------------------------------------------------------

mod i18n_table;

/// 0 = ja, 1 = en, 2..=19 = i18n_table columns in order.
static LANG: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

fn lang_from_code(code: &str) -> Option<u8> {
    let c = code.to_ascii_lowercase().replace('_', "-");
    let primary = c.split('-').next().unwrap_or("");
    Some(match c.as_str() {
        "ja" => 0,
        "en" => 1,
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" => 3,
        _ => match primary {
            "ja" => 0,
            "en" => 1,
            "zh" => 2,
            "ko" => 4,
            "es" => 5,
            "pt" => 6,
            "fr" => 7,
            "de" => 8,
            "it" => 9,
            "ru" => 10,
            "uk" => 11,
            "ar" => 12,
            "hi" => 13,
            "id" | "in" => 14,
            "tr" => 15,
            "pl" => 16,
            "nl" => 17,
            "vi" => 18,
            "th" => 19,
            _ => return None,
        },
    })
}

fn init_lang(args: &[String]) {
    let mut lang: Option<u8> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--lang" {
            if let Some(v) = args.get(i + 1) {
                lang = lang_from_code(v);
            }
        } else if let Some(v) = args[i].strip_prefix("--lang=") {
            lang = lang_from_code(v);
        }
        i += 1;
    }
    if lang.is_none() {
        if let Ok(v) = env::var("NVUP_LANG") {
            lang = lang_from_code(&v);
        }
    }
    if lang.is_none() {
        #[cfg(windows)]
        {
            #[link(name = "kernel32")]
            extern "system" {
                fn GetUserDefaultUILanguage() -> u16;
            }
            let id = unsafe { GetUserDefaultUILanguage() };
            let primary = id & 0x3ff;
            let sub = id >> 10;
            lang = Some(match primary {
                0x11 => 0,                                   // Japanese
                0x04 if sub == 0x01 || sub == 0x03 || sub == 0x05 => 3, // zh-TW/HK/MO
                0x04 => 2,                                   // Chinese (Simplified)
                0x12 => 4,                                   // Korean
                0x0a => 5,                                   // Spanish
                0x16 => 6,                                   // Portuguese
                0x0c => 7,                                   // French
                0x07 => 8,                                   // German
                0x10 => 9,                                   // Italian
                0x19 => 10,                                  // Russian
                0x22 => 11,                                  // Ukrainian
                0x01 => 12,                                  // Arabic
                0x39 => 13,                                  // Hindi
                0x21 => 14,                                  // Indonesian
                0x1f => 15,                                  // Turkish
                0x15 => 16,                                  // Polish
                0x13 => 17,                                  // Dutch
                0x2a => 18,                                  // Vietnamese
                0x1e => 19,                                  // Thai
                _ => 1,                                      // English fallback
            });
        }
        #[cfg(not(windows))]
        {
            lang = lang_from_code(&env::var("LANG").unwrap_or_default());
        }
    }
    LANG.store(lang.unwrap_or(1), std::sync::atomic::Ordering::SeqCst);
}

fn tr_lookup(en: &'static str) -> &'static str {
    let lang = LANG.load(std::sync::atomic::Ordering::SeqCst);
    if lang < 2 {
        return en;
    }
    for (key, cols) in i18n_table::TABLE {
        if *key == en {
            return cols[(lang - 2) as usize];
        }
    }
    en
}

fn tr(ja: &'static str, en: &'static str) -> &'static str {
    match LANG.load(std::sync::atomic::Ordering::SeqCst) {
        0 => ja,
        1 => en,
        _ => tr_lookup(en),
    }
}

/// Format with {} placeholders, choosing the template by language.
fn trf(ja: &'static str, en: &'static str, vals: &[String]) -> String {
    let mut out = tr(ja, en).to_string();
    for v in vals {
        out = out.replacen("{}", v, 1);
    }
    out
}

/// Font family with glyph coverage for the current language.
fn ui_font_family() -> &'static str {
    match LANG.load(std::sync::atomic::Ordering::SeqCst) {
        2 => "Microsoft YaHei UI",
        3 => "Microsoft JhengHei UI",
        4 => "Malgun Gothic",
        13 => "Nirmala UI",
        19 => "Leelawadee UI",
        _ => "Segoe UI",
    }
}

const HELP: &str = "\
nvup — NVIDIAドライバーをNVIDIA Appなしで更新する (Windows)

使い方:
  nvup                 更新を確認し、新しければ確認してからインストール
  nvup --check         確認だけ (更新があれば終了コード2)
  nvup --yes           確認プロンプトなしで更新
  nvup --studio        Studioドライバーを対象にする (既定: Game Ready)
  nvup --clean         クリーンインストール (設定が初期化される)
  nvup --with-hdaudio  HD Audioコンポーネントも入れる
  nvup --with-physx    PhysXコンポーネントも入れる
  nvup --download-only ダウンロードと署名検証だけして終了
  nvup --force         同じバージョンでも入れ直す
  nvup --keep          インストール後もインストーラーを残す
  nvup --json          --check の結果をJSONで出す
  nvup --notify        更新があればWindowsのトースト通知を出す (同じ版は1回だけ)
  nvup --install-task  毎日12:00とログオン時に --notify を実行するタスクを登録
  nvup --remove-task   そのタスクを削除
  nvup --test-notification  テスト通知を出す
  nvup --tray          タスクトレイに常駐 (6時間ごとにチェック)
  nvup --gui           GUIウィンドウを開く (トレイ常駐も開始)
  nvup --install-tray  常駐を自動起動に登録して今すぐ開始
  nvup --remove-tray   常駐と自動起動を解除
  nvup --gpu <名前>    GPU名を手動指定 (例: \"RTX 3060 Ti\")
  nvup --current <版>  現在のバージョンを手動指定 (例: 621.01)
  nvup --help / --version

既定では Display.Driver コンポーネントだけをサイレントインストールする。
NVIDIA App / GeForce Experience は入らない。
ダウンロード先は NVIDIA公式 (*.download.nvidia.com) のみで、
実行前にAuthenticode署名 (NVIDIA発行) を検証する。

終了コード: 0=最新/完了  1=エラー  2=更新あり(--check)  3=完了・再起動が必要
";

const HELP_EN: &str = "\\
nvup - update the NVIDIA driver without the NVIDIA App (Windows)

Usage:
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
  nvup --gpu <name>    Override the GPU name (e.g. \"RTX 3060 Ti\")
  nvup --current <ver> Override the current version (e.g. 621.01)
  nvup --lang <code>   UI language: ja en zh zh-tw ko es pt fr de it ru\n                       uk ar hi id tr pl nl vi th (default: auto-detect)
  nvup --help / --version

By default only the Display.Driver component is installed silently.
The NVIDIA App / GeForce Experience is never installed.
Downloads come only from NVIDIA (*.download.nvidia.com) and the
Authenticode signature (issued to NVIDIA) is verified before running.

Exit codes: 0=up to date/done  1=error  2=update available (--check)
            3=done, reboot required
";

fn parse_args(args: &[String]) -> Result<Option<Opts>, String> {
    let mut o = Opts::default();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        match a {
            "--help" | "-h" | "/?" => {
                print!("{}", if LANG.load(std::sync::atomic::Ordering::SeqCst) == 0 { HELP } else { HELP_EN });
                return Ok(None);
            }
            "--lang" => {
                i += 1; // value handled by init_lang
            }
            a if a.starts_with("--lang=") => {}
            "--version" | "-V" => {
                println!("nvup {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--check" => o.check_only = true,
            "--download-only" => o.download_only = true,
            "--yes" | "-y" => o.yes = true,
            "--studio" => o.studio = true,
            "--clean" => o.clean = true,
            "--force" => o.force = true,
            "--keep" => o.keep_installer = true,
            "--with-hdaudio" => o.with_hdaudio = true,
            "--with-physx" => o.with_physx = true,
            "--json" => o.json = true,
            "--notify" => o.notify = true,
            "--test-notification" => o.test_notification = true,
            "--install-task" => o.install_task = true,
            "--remove-task" => o.remove_task = true,
            "--tray" => o.tray = true,
            "--gui" => o.gui = true,
            "--progress-demo" => {
                i += 1;
                o.progress_demo = args.get(i).and_then(|v| v.parse().ok());
                o.gui = true;
            }
            "--install-tray" => o.install_tray = true,
            "--remove-tray" => o.remove_tray = true,
            "--gpu" => {
                i += 1;
                o.gpu_override = Some(args.get(i).ok_or(tr("--gpu には値が必要", "--gpu needs a value"))?.clone());
            }
            "--current" => {
                i += 1;
                o.current_override = Some(args.get(i).ok_or(tr("--current には値が必要", "--current needs a value"))?.clone());
            }
            other => return Err(trf("不明なオプション: {} (--help を参照)", "Unknown option: {} (see --help)", &[other.to_string()])),
        }
        i += 1;
    }
    Ok(Some(o))
}

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

fn run_capture(program: &Path, args: &[&str]) -> io::Result<(bool, String)> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let out = cmd.output()?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.stderr.is_empty() {
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        s.push_str(&String::from_utf8_lossy(&out.stderr));
    }
    Ok((out.status.success(), s))
}

fn curl_path() -> PathBuf {
    if let Ok(p) = env::var("NVUP_CURL") {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    {
        if let Ok(root) = env::var("SystemRoot") {
            let p = PathBuf::from(root).join("System32").join("curl.exe");
            if p.exists() {
                return p;
            }
        }
        PathBuf::from("curl.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("curl")
    }
}

fn http_get(url: &str) -> Result<String, String> {
    let curl = curl_path();
    let (ok, body) = run_capture(
        &curl,
        &[
            "-sS",
            "--fail",
            "--location",
            "--max-time",
            "60",
            "-A",
            "nvup/0.1",
            url,
        ],
    )
    .map_err(|e| trf("curl を実行できない: {}", "Cannot run curl: {}", &[e.to_string()]))?;
    if !ok {
        return Err(trf("取得失敗: {}\n{}", "Fetch failed: {}\n{}", &[url.to_string(), body.trim().to_string()]));
    }
    Ok(body)
}

/// "621.47" -> (621, 47); tolerant of extra components.
fn parse_version(v: &str) -> Option<Vec<u64>> {
    let parts: Vec<u64> = v
        .trim()
        .split('.')
        .map(|p| p.trim().parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    if parts.is_empty() {
        None
    } else {
        Some(parts)
    }
}

fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (pa, pb) = (parse_version(a), parse_version(b));
    match (pa, pb) {
        (Some(x), Some(y)) => {
            for i in 0..x.len().max(y.len()) {
                let (u, w) = (x.get(i).copied().unwrap_or(0), y.get(i).copied().unwrap_or(0));
                if u != w {
                    return u.cmp(&w);
                }
            }
            std::cmp::Ordering::Equal
        }
        _ => a.cmp(b),
    }
}

/// WMI DriverVersion "32.0.16.2147" -> NVIDIA version "621.47".
#[cfg_attr(not(windows), allow(dead_code))]
fn wmi_to_nvidia_version(wmi: &str) -> Option<String> {
    let p: Vec<&str> = wmi.trim().split('.').collect();
    if p.len() != 4 {
        return None;
    }
    let third = p[2];
    let fourth = p[3];
    if third.is_empty() || fourth.len() < 4 {
        return None;
    }
    let major = format!("{}{}", &third[third.len() - 1..], &fourth[..2]);
    let minor = &fourth[2..];
    Some(format!("{major}.{minor}"))
}

fn normalize_gpu_name(name: &str) -> String {
    let mut s = name.to_ascii_lowercase();
    for junk in ["nvidia", "geforce", "laptop gpu", "notebook", "(r)", "(tm)"] {
        s = s.replace(junk, " ");
    }
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(n) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(n);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_escape(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

// ---------------------------------------------------------------------------
// GPU / current driver detection
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct GpuInfo {
    name: String,
    driver_version: String,
}

fn nvidia_smi_candidates() -> Vec<PathBuf> {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut v = vec![PathBuf::from("nvidia-smi")];
    #[cfg(windows)]
    {
        if let Ok(root) = env::var("SystemRoot") {
            v.push(PathBuf::from(&root).join("System32").join("nvidia-smi.exe"));
        }
        v.push(PathBuf::from(
            r"C:\Program Files\NVIDIA Corporation\NVSMI\nvidia-smi.exe",
        ));
    }
    v
}

fn detect_gpu() -> Result<GpuInfo, String> {
    for exe in nvidia_smi_candidates() {
        if let Ok((ok, out)) = run_capture(
            &exe,
            &[
                "--query-gpu=name,driver_version",
                "--format=csv,noheader,nounits",
            ],
        ) {
            if ok {
                if let Some(line) = out.lines().find(|l| l.contains(',')) {
                    let mut it = line.rsplitn(2, ',');
                    let ver = it.next().unwrap_or("").trim().to_string();
                    let name = it.next().unwrap_or("").trim().to_string();
                    if !name.is_empty() && parse_version(&ver).is_some() {
                        return Ok(GpuInfo {
                            name,
                            driver_version: ver,
                        });
                    }
                }
            }
        }
    }
    // Fallback: WMI via PowerShell (Windows only).
    #[cfg(windows)]
    {
        let ps = PathBuf::from("powershell.exe");
        let script = "Get-CimInstance Win32_VideoController | Where-Object { $_.Name -match 'NVIDIA' } | Select-Object -First 1 | ForEach-Object { \"$($_.Name)|$($_.DriverVersion)\" }";
        if let Ok((ok, out)) = run_capture(&ps, &["-NoProfile", "-Command", script]) {
            if ok {
                if let Some(line) = out.lines().find(|l| l.contains('|')) {
                    let mut it = line.splitn(2, '|');
                    let name = it.next().unwrap_or("").trim().to_string();
                    let wmi = it.next().unwrap_or("").trim();
                    if let Some(ver) = wmi_to_nvidia_version(wmi) {
                        return Ok(GpuInfo {
                            name,
                            driver_version: ver,
                        });
                    }
                }
            }
        }
    }
    Err(tr("NVIDIA GPUを検出できない (nvidia-smi が見つからない)。--gpu と --current で手動指定できる", "Cannot detect an NVIDIA GPU (nvidia-smi not found). Use --gpu and --current to specify manually").into())
}

// ---------------------------------------------------------------------------
// NVIDIA catalogue: GPU name -> (psid, pfid)
// ---------------------------------------------------------------------------

/// Parse lookupValueSearch XML: repeated <Name>..</Name><Value>123</Value>.
fn parse_lookup_xml(xml: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(nstart) = rest.find("<Name>") {
        let after = &rest[nstart + 6..];
        let Some(nend) = after.find("</Name>") else { break };
        let name = xml_unescape(after[..nend].trim());
        let tail = &after[nend + 7..];
        let Some(vstart) = tail.find("<Value>") else { break };
        let vafter = &tail[vstart + 7..];
        let Some(vend) = vafter.find("</Value>") else { break };
        if let Ok(value) = vafter[..vend].trim().parse::<u64>() {
            out.push((name, value));
        }
        rest = &vafter[vend + 8..];
    }
    out
}

fn lookup(type_id: u64, parent_id: Option<u64>) -> Result<Vec<(String, u64)>, String> {
    let mut url = format!("https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID={type_id}");
    if let Some(p) = parent_id {
        url.push_str(&format!("&ParentID={p}"));
    }
    let body = http_get(&url)?;
    let items = parse_lookup_xml(&body);
    if items.is_empty() {
        return Err(trf("NVIDIAカタログの解析に失敗: {}", "Failed to parse the NVIDIA catalogue: {}", &[url.clone()]));
    }
    Ok(items)
}

/// Likely product-series id from the model number, to avoid scanning the
/// whole catalogue. Verified against the live catalogue 2026-12-18:
/// RTX 50=131, 40=127, 30=120, 20=107, 16=112, 10=101, 900=98,
/// notebooks 50=133, 40=129, 30=123, 20=111, 16=115, 10=102.
fn guess_series_id(gpu_name: &str) -> Option<u64> {
    let lower = gpu_name.to_ascii_lowercase();
    let notebook = lower.contains("laptop") || lower.contains("notebook");
    // First 3-4 digit model number, e.g. 3060, 1660, 980.
    let digits: String = lower
        .split(|c: char| !c.is_ascii_digit())
        .find(|t| t.len() == 3 || t.len() == 4)?
        .to_string();
    let model: u64 = digits.parse().ok()?;
    let series = if model >= 1000 {
        model / 100 // 3060 -> 30, 1660 -> 16, 1080 -> 10
    } else {
        model / 100 // 980 -> 9 (900 series)
    };
    let id = match (series, notebook) {
        (50, false) => 131,
        (50, true) => 133,
        (40, false) => 127,
        (40, true) => 129,
        (30, false) => 120,
        (30, true) => 123,
        (20, false) => 107,
        (20, true) => 111,
        (16, false) => 112,
        (16, true) => 115,
        (10, false) => 101,
        (10, true) => 102,
        (9, false) => 98,
        (7, false) => 95,
        (6, false) => 85,
        _ => return None,
    };
    Some(id)
}

fn find_in_series(psid: u64, gpu_name: &str) -> Option<u64> {
    let products = lookup(3, Some(psid)).ok()?;
    let want = normalize_gpu_name(gpu_name);
    // Exact normalized match first, then containment (handles suffixes
    // like "GDDR6X" variants in catalogue names).
    for (name, pfid) in &products {
        if normalize_gpu_name(name) == want {
            return Some(*pfid);
        }
    }
    for (name, pfid) in &products {
        let n = normalize_gpu_name(name);
        if n.contains(&want) || want.contains(&n) {
            return Some(*pfid);
        }
    }
    None
}

fn resolve_gpu_ids(gpu_name: &str) -> Result<(u64, u64), String> {
    if let Some(psid) = guess_series_id(gpu_name) {
        if let Some(pfid) = find_in_series(psid, gpu_name) {
            return Ok((psid, pfid));
        }
    }
    // Fallback: scan every GeForce/TITAN/RTX series in the catalogue.
    let series_list = lookup(2, None)?;
    for (series_name, psid) in series_list {
        let s = series_name.to_ascii_lowercase();
        if !(s.contains("geforce") || s.contains("titan") || s.contains("rtx")) {
            continue;
        }
        if let Some(pfid) = find_in_series(psid, gpu_name) {
            return Ok((psid, pfid));
        }
    }
    Err(trf("NVIDIAカタログでGPUが見つからない: {}", "GPU not found in the NVIDIA catalogue: {}", &[gpu_name.to_string()]))
}

// ---------------------------------------------------------------------------
// Latest driver lookup (AjaxDriverService)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DriverRelease {
    version: String,
    release_date: String,
    download_url: String,
    file_size: String,
    details_url: String,
    is_studio: bool,
}

/// Extract `"Key" : "value"` from a JSON-ish chunk (values are simple here).
fn json_field(chunk: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let start = chunk.find(&pat)? + pat.len();
    let rest = &chunk[start..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let end = rest.find('"')?;
    Some(rest[..end].replace("\\/", "/"))
}

fn parse_ajax_drivers(body: &str) -> Vec<DriverRelease> {
    let mut out = Vec::new();
    for chunk in body.split("\"downloadInfo\"").skip(1) {
        let Some(version) = json_field(chunk, "Version") else { continue };
        let Some(url) = json_field(chunk, "DownloadURL") else { continue };
        if json_field(chunk, "IsBeta").as_deref() == Some("1") {
            continue;
        }
        out.push(DriverRelease {
            version,
            release_date: json_field(chunk, "ReleaseDateTime").unwrap_or_default(),
            download_url: url,
            file_size: json_field(chunk, "DownloadURLFileSize").unwrap_or_default(),
            details_url: json_field(chunk, "DetailsURL").unwrap_or_default(),
            is_studio: json_field(chunk, "IsCRD").as_deref() == Some("1"),
        });
    }
    out
}

fn windows_os_id() -> u64 {
    // Windows 11 = 135, Windows 10 64-bit = 57 in NVIDIA's catalogue.
    #[cfg(windows)]
    {
        if let Ok((ok, out)) = run_capture(
            Path::new("reg.exe"),
            &[
                "query",
                r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
                "/v",
                "CurrentBuildNumber",
            ],
        ) {
            if ok {
                for tok in out.split_whitespace() {
                    if let Ok(build) = tok.parse::<u64>() {
                        if build >= 22000 {
                            return 135;
                        }
                        if build >= 10240 {
                            return 57;
                        }
                    }
                }
            }
        }
        135 // assume current Windows
    }
    #[cfg(not(windows))]
    {
        135
    }
}

fn language_code() -> u64 {
    #[cfg(windows)]
    {
        if let Ok((ok, out)) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-Command", "(Get-UICulture).LCID"],
        ) {
            if ok {
                if let Ok(n) = out.trim().parse::<u64>() {
                    if n > 0 {
                        return n;
                    }
                }
            }
        }
    }
    1041 // Japanese
}

fn latest_driver(psid: u64, pfid: u64, studio: bool) -> Result<DriverRelease, String> {
    // dltype=1 + upCRD=1 selects Studio; dltype=-1 returns Game Ready
    // (WHQL filter excludes Studio entries, whose IsWHQL flag is 0).
    let (dltype, upcrd, whql) = if studio { (1, 1, 0) } else { (-1, 0, 1) };
    let url = format!(
        "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php\
         ?func=DriverManualLookup&psid={psid}&pfid={pfid}&osID={}&languageCode={}\
         &beta=0&isWHQL={whql}&dltype={dltype}&dch=1&upCRD={upcrd}&qnf=0&ctk=null\
         &sort1=1&numberOfResults=10&is64bit=1",
        windows_os_id(),
        language_code()
    );
    let body = http_get(&url)?;
    let mut candidates: Vec<DriverRelease> = parse_ajax_drivers(&body)
        .into_iter()
        .filter(|d| d.is_studio == studio)
        .collect();
    candidates.sort_by(|a, b| version_cmp(&b.version, &a.version));
    candidates
        .into_iter()
        .next()
        .ok_or_else(|| tr("最新ドライバーが見つからない (NVIDIA API応答に候補なし)", "No driver found (empty NVIDIA API response)").to_string())
}

// ---------------------------------------------------------------------------
// Download + signature verification
// ---------------------------------------------------------------------------

fn validate_download_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or(tr("ダウンロードURLがhttpsではない", "Download URL is not https"))?;
    let host = rest.split('/').next().unwrap_or("");
    if host == "nvidia.com" || host.ends_with(".nvidia.com") {
        Ok(())
    } else {
        Err(trf("NVIDIA公式以外のダウンロードURLを拒否: {}", "Refusing non-NVIDIA download URL: {}", &[host.to_string()]))
    }
}

fn download_dir() -> PathBuf {
    if let Ok(home) = env::var("USERPROFILE").or_else(|_| env::var("HOME")) {
        let d = PathBuf::from(home).join("Downloads").join("NVIDIA");
        if fs::create_dir_all(&d).is_ok() {
            return d;
        }
    }
    env::temp_dir()
}

fn download(url: &str) -> Result<PathBuf, String> {
    download_impl(url, None)
}

/// Download with a 0-100 progress callback (used by the GUI).
fn download_with_progress(
    url: &str,
    progress: &mut dyn FnMut(u8),
) -> Result<PathBuf, String> {
    download_impl(url, Some(progress))
}

fn download_impl(
    url: &str,
    mut progress: Option<&mut dyn FnMut(u8)>,
) -> Result<PathBuf, String> {
    validate_download_url(url)?;
    let file_name = url
        .rsplit('/')
        .next()
        .filter(|s| s.ends_with(".exe"))
        .ok_or(tr("ダウンロードURLからファイル名を取れない", "Cannot get a file name from the download URL"))?
        .to_string();
    let dest = download_dir().join(&file_name);
    let part = dest.with_extension("exe.part");
    if progress.is_none() {
        println!("{}", trf("ダウンロード中: {}", "Downloading: {}", &[file_name.clone()]));
        println!("  {url}");
    }
    let curl = curl_path();
    let mut cmd = Command::new(&curl);
    cmd.args(["-L", "--fail", "--progress-bar", "-C", "-", "-o"])
        .arg(&part)
        .arg(url);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let success = if let Some(cb) = progress.as_deref_mut() {
        use std::io::Read as _;
        cmd.stdout(Stdio::null()).stderr(Stdio::piped());
        let mut child = cmd
            .spawn()
            .map_err(|e| trf("curl を実行できない: {}", "Cannot run curl: {}", &[e.to_string()]))?;
        if let Some(mut err) = child.stderr.take() {
            let mut buf = [0u8; 4096];
            let mut tail = String::new();
            loop {
                match err.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        tail.push_str(&String::from_utf8_lossy(&buf[..n]));
                        if tail.len() > 512 {
                            tail = tail.split_off(tail.len() - 512);
                        }
                        if let Some(pct) = parse_curl_percent(&tail) {
                            cb(pct);
                        }
                    }
                    Err(_) => break,
                }
            }
        }
        child
            .wait()
            .map_err(|e| trf("curl 待機失敗: {}", "curl wait failed: {}", &[e.to_string()]))?
            .success()
    } else {
        cmd.status()
            .map_err(|e| trf("curl を実行できない: {}", "Cannot run curl: {}", &[e.to_string()]))?
            .success()
    };
    if !success {
        return Err(tr("ダウンロード失敗 (途中ファイルは残してあるので再実行で再開できる)", "Download failed (partial file kept; rerun to resume)").into());
    }
    let meta = fs::metadata(&part).map_err(|e| e.to_string())?;
    if meta.len() < 100 * 1024 * 1024 {
        return Err(trf(
            "ダウンロードしたファイルが小さすぎる ({} bytes)。破損の可能性",
            "Downloaded file is too small ({} bytes); possibly corrupt",
            &[meta.len().to_string()],
        ));
    }
    // MZ header sanity check (first bytes only, not the whole 1GB file).
    {
        use std::io::Read as _;
        let mut head = [0u8; 2];
        let ok = fs::File::open(&part)
            .and_then(|mut f| f.read_exact(&mut head))
            .is_ok();
        if !ok || &head != b"MZ" {
            return Err(tr("ダウンロードしたファイルが実行ファイルではない", "Downloaded file is not an executable").into());
        }
    }
    let _ = fs::remove_file(&dest);
    fs::rename(&part, &dest).map_err(|e| trf("ファイル移動失敗: {}", "Cannot move file: {}", &[e.to_string()]))?;
    if progress.is_none() {
        println!(
            "{}",
            trf(
                "ダウンロード完了: {} ({:.0} MB)",
                "Download complete: {} ({:.0} MB)",
                &[
                    dest.display().to_string(),
                    format!("{:.0}", meta.len() as f64 / 1_048_576.0),
                ],
            )
        );
    }
    Ok(dest)
}

/// Last "NN.N%" in curl --progress-bar output.
fn parse_curl_percent(text: &str) -> Option<u8> {
    let pct_pos = text.rfind('%')?;
    let before = &text[..pct_pos];
    let num: String = before
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    let v: f32 = num.parse().ok()?;
    Some(v.clamp(0.0, 100.0) as u8)
}

fn verify_signature(installer: &Path) -> Result<String, String> {
    #[cfg(windows)]
    {
        let script = format!(
            "$s = Get-AuthenticodeSignature -LiteralPath '{}'; \
             if ($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -match 'NVIDIA') \
             {{ 'OK ' + $s.SignerCertificate.Subject }} else {{ 'NG ' + $s.Status }}",
            installer.display().to_string().replace('\'', "''")
        );
        let (ok, out) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-Command", &script],
        )
        .map_err(|e| trf("署名検証を実行できない: {}", "Cannot run signature verification: {}", &[e.to_string()]))?;
        let line = out.trim();
        if ok && line.starts_with("OK") {
            return Ok(line[3..].trim().to_string());
        }
        return Err(trf(
            "Authenticode署名が不正なため中止する: {}",
            "Aborting: invalid Authenticode signature: {}",
            &[line.to_string()],
        ));
    }
    #[cfg(not(windows))]
    {
        let _ = installer;
        Err(tr("署名検証はWindowsでのみ可能", "Signature verification is Windows-only").into())
    }
}

// ---------------------------------------------------------------------------
// Install (driver component only, silent)
// ---------------------------------------------------------------------------

fn is_admin() -> bool {
    #[cfg(windows)]
    {
        let script = "[bool](([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator))";
        if let Ok((ok, out)) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-Command", script],
        ) {
            return ok && out.trim().eq_ignore_ascii_case("true");
        }
        false
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Extract the package with Windows' built-in tar.exe and run setup.exe
/// with only the requested components. Falls back to passing the switches
/// straight to the self-extracting package.
/// Returns setup exit code: 0 = ok, 1 = ok but reboot required, else error.
fn install_package(installer: &Path, clean: bool, extra_components: &[String]) -> i32 {
    let mut components: Vec<String> = vec!["Display.Driver".to_string()];
    let extract_dir = env::temp_dir().join(format!("nvup-extract-{}", std::process::id()));
    let _ = fs::remove_dir_all(&extract_dir);
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut setup_path: Option<PathBuf> = None;

    #[cfg(windows)]
    {
        if fs::create_dir_all(&extract_dir).is_ok() {
            let tar = PathBuf::from(
                env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()),
            )
            .join("System32")
            .join("tar.exe");
            println!("{}", tr("パッケージを展開中...", "Extracting package..."));
            let st = Command::new(&tar)
                .arg("-xf")
                .arg(installer)
                .arg("-C")
                .arg(&extract_dir)
                .status();
            if let Ok(s) = st {
                let candidate = extract_dir.join("setup.exe");
                if s.success() && candidate.exists() {
                    setup_path = Some(candidate);
                    // Map requested extras to actual component folder names.
                    if let Ok(entries) = fs::read_dir(&extract_dir) {
                        let folders: Vec<String> = entries
                            .filter_map(|e| e.ok())
                            .filter(|e| e.path().is_dir())
                            .map(|e| e.file_name().to_string_lossy().into_owned())
                            .collect();
                        for want in extra_components {
                            if let Some(found) = folders
                                .iter()
                                .find(|f| f.to_ascii_lowercase().contains(want))
                            {
                                components.push(found.clone());
                            } else {
                                eprintln!("{}", trf("警告: コンポーネント {} がパッケージ内にないのでスキップ", "Warning: component {} not in package, skipping", &[want.clone()]));
                            }
                        }
                    }
                }
            }
        }
    }

    let program: PathBuf = setup_path.clone().unwrap_or_else(|| installer.to_path_buf());
    if setup_path.is_none() {
        // Could not extract: pass switches to the package itself and take
        // the requested component names at face value.
        for want in extra_components {
            components.push(match want.as_str() {
                "hdaudio" => "HDAudio".to_string(),
                "physx" => "PhysX".to_string(),
                other => other.to_string(),
            });
        }
    }

    let log_dir = env::temp_dir().join("nvup-logs");
    let _ = fs::create_dir_all(&log_dir);
    let mut cmd = Command::new(&program);
    cmd.arg("-s").arg("-n");
    for c in &components {
        cmd.arg(c);
    }
    if clean {
        cmd.arg("-clean");
    }
    cmd.arg("-noeula")
        .arg("-nofinish")
        .arg(format!("-log:{}", log_dir.display()))
        .arg("-loglevel:6");
    if let Some(dir) = program.parent() {
        cmd.current_dir(dir);
    }
    println!(
        "{}",
        trf(
            "インストール中 (コンポーネント: {})...",
            "Installing (components: {})...",
            &[components.join(", ")],
        )
    );
    println!("{}", tr("画面が一瞬暗くなることがある。終わるまで待って。", "The screen may flicker. Please wait."));
    let code = match cmd.status() {
        Ok(s) => s.code().unwrap_or(-1),
        Err(e) => {
            eprintln!("{}", trf("インストーラーを実行できない: {}", "Cannot run installer: {}", &[e.to_string()]));
            -1
        }
    };
    let _ = fs::remove_dir_all(&extract_dir);
    if code != 0 && code != 1 {
        eprintln!("{}", trf("インストーラーログ: {}", "Installer log: {}", &[log_dir.display().to_string()]));
    }
    code
}

/// Run the install step elevated (UAC) if needed. Returns setup exit code.
fn install_elevated(installer: &Path, clean: bool, extra: &[String]) -> Result<i32, String> {
    if is_admin() {
        return Ok(install_package(installer, clean, extra));
    }
    #[cfg(windows)]
    {
        println!("{}", tr("管理者権限が必要なのでUACを確認して。", "Administrator rights needed; please approve the UAC prompt."));
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let q = |s: &str| s.replace('\'', "''");
        let mut arg_list = format!(
            "'__install','{}','{}'",
            q(&installer.display().to_string()),
            if clean { "1" } else { "0" }
        );
        for c in extra {
            arg_list.push_str(&format!(",'{}'", q(c)));
        }
        let script = format!(
            "$p = Start-Process -FilePath '{}' -ArgumentList @({}) -Verb RunAs -Wait -PassThru; exit $p.ExitCode",
            q(&exe.display().to_string()),
            arg_list
        );
        let status = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", &script])
            .status()
            .map_err(|e| trf("昇格実行に失敗: {}", "Elevated run failed: {}", &[e.to_string()]))?;
        return Ok(status.code().unwrap_or(-1));
    }
    #[cfg(not(windows))]
    {
        let _ = (installer, clean, extra);
        Err(tr("インストールはWindowsでのみ可能", "Install is Windows-only").into())
    }
}


// ---------------------------------------------------------------------------
// Desktop notification + scheduled task
// ---------------------------------------------------------------------------

fn app_data_dir() -> PathBuf {
    let base = env::var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| env::temp_dir());
    let dir = base.join("nvup");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn last_notified_path() -> PathBuf {
    app_data_dir().join("last-notified.txt")
}

fn should_notify(last_notified: Option<&str>, latest: &str) -> bool {
    last_notified.map(|v| v.trim()) != Some(latest)
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn ps_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// Show a Windows toast. Registers an AppUserModelId for nvup first so the
/// toast is attributed to nvup; falls back to a tray balloon tip.
fn show_toast(title: &str, body: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let toast_xml = format!(
            "<toast><visual><binding template=\"ToastGeneric\">\
             <text>{}</text><text>{}</text></binding></visual></toast>",
            xml_escape(title),
            xml_escape(body)
        );
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             $appId='SEKITEI.nvup'; \
             $reg=\"HKCU:\\Software\\Classes\\AppUserModelId\\$appId\"; \
             if (-not (Test-Path $reg)) {{ New-Item -Path $reg -Force | Out-Null }}; \
             New-ItemProperty -Path $reg -Name DisplayName -Value 'nvup' -PropertyType String -Force | Out-Null; \
             [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType=WindowsRuntime] | Out-Null; \
             [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType=WindowsRuntime] | Out-Null; \
             $xml = New-Object Windows.Data.Xml.Dom.XmlDocument; \
             $xml.LoadXml('{}'); \
             $toast = [Windows.UI.Notifications.ToastNotification]::new($xml); \
             [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId).Show($toast)",
            ps_quote(&toast_xml)
        );
        let (ok, out) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script],
        )
        .map_err(|e| trf("通知を実行できない: {}", "Cannot run notification: {}", &[e.to_string()]))?;
        if ok {
            return Ok(());
        }
        eprintln!("{}", trf("トースト通知に失敗、バルーン通知に切り替える: {}", "Toast failed, falling back to balloon: {}", &[out.trim().to_string()]));
        let balloon = format!(
            "Add-Type -AssemblyName System.Windows.Forms; \
             Add-Type -AssemblyName System.Drawing; \
             $n = New-Object System.Windows.Forms.NotifyIcon; \
             $n.Icon = [System.Drawing.SystemIcons]::Information; \
             $n.Visible = $true; \
             $n.ShowBalloonTip(10000, '{}', '{}', [System.Windows.Forms.ToolTipIcon]::Info); \
             Start-Sleep -Seconds 7; $n.Dispose()",
            ps_quote(title),
            ps_quote(body)
        );
        let (ok2, out2) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-WindowStyle", "Hidden", "-Command", &balloon],
        )
        .map_err(|e| trf("通知を実行できない: {}", "Cannot run notification: {}", &[e.to_string()]))?;
        if ok2 {
            Ok(())
        } else {
            Err(trf("通知に失敗: {}", "Notification failed: {}", &[out2.trim().to_string()]))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (title, body);
        Err(tr("デスクトップ通知はWindowsでのみ可能", "Desktop notifications are Windows-only").into())
    }
}

const TASK_NAME: &str = "nvup driver check";

/// Copy nvup to %LOCALAPPDATA%\Programs\nvup and register a scheduled task
/// that runs `nvup --notify` daily at 12:00 and at logon.
fn install_task() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        let dest = copy_self_to_programs()?;
        let dest_dir = dest.parent().unwrap().to_path_buf();
        let script = format!(
            "$ErrorActionPreference='Stop'; \
             $action = New-ScheduledTaskAction -Execute '{}' -Argument '--notify' -WorkingDirectory '{}'; \
             $daily = New-ScheduledTaskTrigger -Daily -At 12:00; \
             $logon = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME; \
             try {{ $logon.Delay = 'PT2M' }} catch {{ }}; \
             $settings = New-ScheduledTaskSettingsSet -StartWhenAvailable -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Minutes 10); \
             Register-ScheduledTask -TaskName '{}' -Action $action -Trigger @($daily, $logon) -Settings $settings -Description 'NVIDIA driver update check (nvup). Toasts when a new driver is out.' -Force | Out-Null",
            ps_quote(&dest.display().to_string()),
            ps_quote(&dest_dir.display().to_string()),
            TASK_NAME
        );
        let (ok, out) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-Command", &script],
        )
        .map_err(|e| trf("タスク登録を実行できない: {}", "Cannot register task: {}", &[e.to_string()]))?;
        if !ok {
            return Err(trf("タスク登録に失敗: {}", "Task registration failed: {}", &[out.trim().to_string()]));
        }
        Ok(dest)
    }
    #[cfg(not(windows))]
    {
        Err(tr("タスク登録はWindowsでのみ可能", "Task registration is Windows-only").into())
    }
}

fn remove_task() -> Result<(), String> {
    #[cfg(windows)]
    {
        let script = format!(
            "Unregister-ScheduledTask -TaskName '{}' -Confirm:$false -ErrorAction Stop",
            TASK_NAME
        );
        let (ok, out) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-Command", &script],
        )
        .map_err(|e| trf("タスク削除を実行できない: {}", "Cannot delete task: {}", &[e.to_string()]))?;
        if ok {
            Ok(())
        } else {
            Err(trf("タスク削除に失敗: {}", "Task deletion failed: {}", &[out.trim().to_string()]))
        }
    }
    #[cfg(not(windows))]
    {
        Err(tr("タスク削除はWindowsでのみ可能", "Task deletion is Windows-only").into())
    }
}

// ---------------------------------------------------------------------------
// Tray resident mode (taskbar notification area)
// ---------------------------------------------------------------------------

#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;

#[cfg(windows)]
fn wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn copy_self_to_programs() -> Result<PathBuf, String> {
    let src = env::current_exe().map_err(|e| e.to_string())?;
    let dest_dir = PathBuf::from(
        env::var("LOCALAPPDATA").map_err(|_| tr("LOCALAPPDATA がない", "LOCALAPPDATA is not set").to_string())?,
    )
    .join("Programs")
    .join("nvup");
    fs::create_dir_all(&dest_dir).map_err(|e| e.to_string())?;
    let dest = dest_dir.join("nvup.exe");
    let same = dest.exists()
        && fs::canonicalize(&src).ok() == fs::canonicalize(&dest).ok();
    if !same {
        fs::copy(&src, &dest)
            .map_err(|e| trf("nvup.exe を {} へコピーできない: {}", "Cannot copy nvup.exe to {}: {}", &[dest.display().to_string(), e.to_string()]))?;
    }
    Ok(dest)
}

#[cfg(windows)]
mod tray {
    use super::*;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
    use std::sync::Mutex;

    pub type Hwnd = *mut c_void;
    type Hicon = *mut c_void;
    type Hmenu = *mut c_void;
    type Hinstance = *mut c_void;
    type WndProc = extern "system" fn(Hwnd, u32, usize, isize) -> isize;

    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_COMMAND: u32 = 0x0111;
    const WM_TIMER: u32 = 0x0113;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;
    const WM_APP: u32 = 0x8000;
    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_CHECK_DONE: u32 = WM_APP + 2;
    const WM_REQUEST_CHECK: u32 = WM_APP + 3;
    const NIN_BALLOONUSERCLICK: u32 = 0x0405;
    const NIM_ADD: u32 = 0;
    const NIM_MODIFY: u32 = 1;
    const NIM_DELETE: u32 = 2;
    const NIM_SETVERSION: u32 = 4;
    const NIF_MESSAGE: u32 = 0x01;
    const NIF_ICON: u32 = 0x02;
    const NIF_TIP: u32 = 0x04;
    const NIF_INFO: u32 = 0x10;
    const MF_STRING: u32 = 0;
    const MF_GRAYED: u32 = 0x1;
    const MF_SEPARATOR: u32 = 0x800;
    const ID_CHECK: usize = 1001;
    const ID_UPDATE: usize = 1002;
    const ID_EXIT: usize = 1003;
    const ID_DETAILS: usize = 1004;
    pub const CLASS_NAME: &str = "nvupTrayWindow";

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<WndProc>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: Hinstance,
        h_icon: Hicon,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: Hicon,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Hwnd,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: Point,
        l_private: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        h_wnd: Hwnd,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: Hicon,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: Guid,
        h_balloon_icon: Hicon,
    }

    #[repr(C)]
    struct BitmapInfoHeader {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BitmapInfo {
        bmi_header: BitmapInfoHeader,
        bmi_colors: [u32; 1],
    }

    #[repr(C)]
    struct IconInfo {
        f_icon: i32,
        x_hotspot: u32,
        y_hotspot: u32,
        hbm_mask: *mut c_void,
        hbm_color: *mut c_void,
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(cls: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            ex_style: u32,
            class_name: *const u16,
            window_name: *const u16,
            style: u32,
            x: i32,
            y: i32,
            w: i32,
            h: i32,
            parent: Hwnd,
            menu: Hmenu,
            instance: Hinstance,
            param: *mut c_void,
        ) -> Hwnd;
        fn DefWindowProcW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: Hwnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(code: i32);
        fn PostMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> i32;
        fn DestroyWindow(hwnd: Hwnd) -> i32;
        fn SetTimer(hwnd: Hwnd, id: usize, elapse_ms: u32, proc: Option<WndProc>) -> usize;
        fn KillTimer(hwnd: Hwnd, id: usize) -> i32;
        fn GetCursorPos(pt: *mut Point) -> i32;
        fn SetForegroundWindow(hwnd: Hwnd) -> i32;
        fn CreatePopupMenu() -> Hmenu;
        fn AppendMenuW(menu: Hmenu, flags: u32, id: usize, text: *const u16) -> i32;
        fn TrackPopupMenu(
            menu: Hmenu,
            flags: u32,
            x: i32,
            y: i32,
            reserved: i32,
            hwnd: Hwnd,
            rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(menu: Hmenu) -> i32;
        fn LoadCursorW(instance: Hinstance, name: *const u16) -> *mut c_void;
        fn RegisterWindowMessageW(name: *const u16) -> u32;
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> Hwnd;
        fn CreateIconIndirect(info: *mut IconInfo) -> Hicon;
        fn DestroyIcon(icon: Hicon) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Hinstance;
        fn CreateMutexW(attrs: *mut c_void, initial_owner: i32, name: *const u16) -> *mut c_void;
        fn GetLastError() -> u32;
        fn FreeConsole() -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(message: u32, data: *mut NotifyIconDataW) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateDIBSection(
            dc: *mut c_void,
            info: *const BitmapInfo,
            usage: u32,
            bits: *mut *mut c_void,
            section: *mut c_void,
            offset: u32,
        ) -> *mut c_void;
        fn CreateBitmap(w: i32, h: i32, planes: u32, bit_count: u32, bits: *const c_void)
            -> *mut c_void;
        fn DeleteObject(obj: *mut c_void) -> i32;
    }

    #[derive(Clone)]
    struct TrayState {
        gpu: String,
        current: String,
        latest: String,
        details_url: String,
        update: bool,
        checking: bool,
        studio: bool,
        status: String,
    }

    impl TrayState {
        const fn new() -> Self {
            TrayState {
                gpu: String::new(),
                current: String::new(),
                latest: String::new(),
                details_url: String::new(),
                update: false,
                checking: false,
                studio: false,
                status: String::new(),
            }
        }
    }

    static STATE: Mutex<TrayState> = Mutex::new(TrayState::new());
    static TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
    static TRAY_ICON: AtomicUsize = AtomicUsize::new(0);
    static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);

    fn dist_to_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
        let (dx, dy) = (x2 - x1, y2 - y1);
        let len2 = dx * dx + dy * dy;
        let t = if len2 == 0.0 {
            0.0
        } else {
            (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0)
        };
        let (cx, cy) = (x1 + t * dx, y1 + t * dy);
        ((px - cx) * (px - cx) + (py - cy) * (py - cy)).sqrt()
    }

    /// NVIDIA-green circle with a white "N", drawn pixel by pixel.
    fn make_icon() -> Hicon {
        const S: i32 = 32;
        let mut pixels: Vec<u32> = vec![0; (S * S) as usize];
        for y in 0..S {
            for x in 0..S {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                let d = ((fx - 16.0).powi(2) + (fy - 16.0).powi(2)).sqrt();
                if d > 15.0 {
                    continue;
                }
                let alpha = if d > 14.0 {
                    ((15.0 - d) * 255.0) as u32
                } else {
                    255
                };
                // White N: two stems and a diagonal.
                let n_dist = dist_to_segment(fx, fy, 11.0, 22.0, 11.0, 10.0)
                    .min(dist_to_segment(fx, fy, 11.0, 10.0, 21.0, 22.0))
                    .min(dist_to_segment(fx, fy, 21.0, 22.0, 21.0, 10.0));
                let (r, g, b) = if n_dist < 1.6 {
                    (255u32, 255u32, 255u32)
                } else {
                    (0x76u32, 0xB9u32, 0x00u32) // NVIDIA green
                };
                pixels[(y * S + x) as usize] = (alpha << 24) | (r << 16) | (g << 8) | b;
            }
        }
        unsafe {
            let info = BitmapInfo {
                bmi_header: BitmapInfoHeader {
                    bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                    bi_width: S,
                    bi_height: -S, // top-down
                    bi_planes: 1,
                    bi_bit_count: 32,
                    bi_compression: 0,
                    bi_size_image: 0,
                    bi_x_pels_per_meter: 0,
                    bi_y_pels_per_meter: 0,
                    bi_clr_used: 0,
                    bi_clr_important: 0,
                },
                bmi_colors: [0],
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let color_bmp = CreateDIBSection(
                std::ptr::null_mut(),
                &info,
                0,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if color_bmp.is_null() || bits.is_null() {
                return std::ptr::null_mut();
            }
            std::ptr::copy_nonoverlapping(
                pixels.as_ptr(),
                bits as *mut u32,
                pixels.len(),
            );
            let mask_bmp = CreateBitmap(S, S, 1, 1, std::ptr::null());
            let mut icon_info = IconInfo {
                f_icon: 1,
                x_hotspot: 0,
                y_hotspot: 0,
                hbm_mask: mask_bmp,
                hbm_color: color_bmp,
            };
            let icon = CreateIconIndirect(&mut icon_info);
            DeleteObject(color_bmp);
            DeleteObject(mask_bmp);
            icon
        }
    }

    fn fill_wide(dst: &mut [u16], s: &str) {
        let w: Vec<u16> = s.encode_utf16().collect();
        let n = w.len().min(dst.len() - 1);
        dst[..n].copy_from_slice(&w[..n]);
        dst[n] = 0;
    }

    fn notify_data(hwnd: Hwnd) -> NotifyIconDataW {
        let mut data: NotifyIconDataW = unsafe { std::mem::zeroed() };
        data.cb_size = std::mem::size_of::<NotifyIconDataW>() as u32;
        data.h_wnd = hwnd;
        data.u_id = 1;
        data.u_callback_message = WM_TRAY_CALLBACK;
        data.h_icon = TRAY_ICON.load(Ordering::SeqCst) as Hicon;
        data
    }

    fn tooltip_text() -> String {
        let st = STATE.lock().unwrap();
        if st.latest.is_empty() {
            tr("nvup - チェック中", "nvup - checking").to_string()
        } else if st.update {
            trf(
                "nvup - 新版 {} あり (現在 {})",
                "nvup - {} available (current {})",
                &[st.latest.clone(), st.current.clone()],
            )
        } else {
            trf("nvup - {} {} 最新", "nvup - {} {} up to date", &[st.gpu.clone(), st.current.clone()])
        }
    }

    fn add_icon(hwnd: Hwnd) {
        let mut data = notify_data(hwnd);
        data.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        fill_wide(&mut data.sz_tip, &tooltip_text());
        unsafe {
            Shell_NotifyIconW(NIM_ADD, &mut data);
            data.u_timeout = 4; // NOTIFYICON_VERSION_4
            Shell_NotifyIconW(NIM_SETVERSION, &mut data);
        }
    }

    fn update_tooltip(hwnd: Hwnd) {
        let mut data = notify_data(hwnd);
        data.u_flags = NIF_TIP;
        fill_wide(&mut data.sz_tip, &tooltip_text());
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut data) };
    }

    fn balloon(hwnd: Hwnd, title: &str, body: &str) {
        let mut data = notify_data(hwnd);
        data.u_flags = NIF_INFO;
        fill_wide(&mut data.sz_info_title, title);
        fill_wide(&mut data.sz_info, body);
        data.dw_info_flags = 1; // NIIF_INFO
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut data) };
    }

    fn current_studio() -> bool {
        STATE.lock().unwrap().studio
    }

    fn start_check(hwnd: Hwnd, manual: bool, studio: bool) {
        {
            let mut st = STATE.lock().unwrap();
            if st.checking {
                return;
            }
            st.checking = true;
            st.studio = studio;
        }
        let hwnd_addr = hwnd as usize;
        std::thread::spawn(move || {
            let result = (|| -> Result<(GpuInfo, DriverRelease), String> {
                let gpu = detect_gpu()?;
                let (psid, pfid) = resolve_gpu_ids(&gpu.name)?;
                let latest = latest_driver(psid, pfid, studio)?;
                Ok((gpu, latest))
            })();
            let code: usize = match result {
                Ok((gpu, latest)) => {
                    let update = version_cmp(&latest.version, &gpu.driver_version)
                        == std::cmp::Ordering::Greater;
                    let mut st = STATE.lock().unwrap();
                    st.gpu = gpu.name;
                    st.current = gpu.driver_version;
                    st.latest = latest.version;
                    st.details_url = latest.details_url;
                    st.update = update;
                    st.checking = false;
                    st.status.clear();
                    if update { 1 } else { 0 }
                }
                Err(e) => {
                    let mut st = STATE.lock().unwrap();
                    st.checking = false;
                    st.status = e;
                    2
                }
            };
            unsafe {
                PostMessageW(
                    hwnd_addr as Hwnd,
                    WM_CHECK_DONE,
                    code,
                    manual as isize,
                );
            }
        });
    }

    fn show_menu(hwnd: Hwnd) {
        let st = STATE.lock().unwrap().clone();
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            let header = if st.latest.is_empty() {
                tr("nvup - チェック中...", "nvup - checking...").to_string()
            } else {
                trf("{} {} / 最新 {}", "{} {} / latest {}", &[st.gpu.clone(), st.current.clone(), st.latest.clone()])
            };
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, wide(&header).as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, ID_OPEN, wide(tr("開く", "Open")).as_ptr());
            AppendMenuW(menu, MF_STRING, ID_CHECK, wide(tr("今すぐチェック", "Check now")).as_ptr());
            let update_label = if st.update {
                trf("アップデートする ({} が出てる)", "Update ({} available)", &[st.latest.clone()])
            } else {
                tr("アップデートする", "Update").to_string()
            };
            AppendMenuW(menu, MF_STRING, ID_UPDATE, wide(&update_label).as_ptr());
            if !st.details_url.is_empty() {
                AppendMenuW(
                    menu,
                    MF_STRING,
                    ID_DETAILS,
                    wide(tr("リリース詳細を開く", "Open release details")).as_ptr(),
                );
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, ID_EXIT, wide(tr("終了", "Exit")).as_ptr());
            let mut pt = Point { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            TrackPopupMenu(menu, 0x0002, pt.x, pt.y, 0, hwnd, std::ptr::null());
            PostMessageW(hwnd, 0, 0, 0); // WM_NULL, menu dismissal fix
            DestroyMenu(menu);
        }
    }

    extern "system" fn wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        unsafe {
            if msg == TASKBAR_CREATED.load(Ordering::SeqCst) && msg != 0 {
                add_icon(hwnd); // Explorer restarted
                return 0;
            }
            match msg {
                WM_TRAY_CALLBACK => {
                    let event = (l & 0xffff) as u32;
                    match event {
                        WM_RBUTTONUP => show_menu(hwnd),
                        0x0202 | WM_LBUTTONDBLCLK => show_gui(), // WM_LBUTTONUP
                        NIN_BALLOONUSERCLICK => show_gui(),
                        _ => {}
                    }
                    0
                }
                WM_COMMAND => {
                    match w & 0xffff {
                        ID_OPEN => show_gui(),
                        ID_CHECK => start_check(hwnd, true, current_studio()),
                        ID_UPDATE => show_gui(),
                        ID_DETAILS => {
                            let url = STATE.lock().unwrap().details_url.clone();
                            if !url.is_empty() {
                                let mut cmd = Command::new("cmd.exe");
                                cmd.args(["/c", "start", "", &url])
                                    .creation_flags(0x0800_0000);
                                let _ = cmd.spawn();
                            }
                        }
                        ID_EXIT => {
                            DestroyWindow(hwnd);
                        }
                        _ => {}
                    }
                    0
                }
                WM_TIMER => {
                    if w == 2 {
                        KillTimer(hwnd, 2); // one-shot initial check
                    }
                    start_check(hwnd, false, current_studio());
                    0
                }
                WM_REQUEST_CHECK => {
                    start_check(hwnd, true, current_studio());
                    0
                }
                WM_REQUEST_SHOW => {
                    show_gui();
                    0
                }
                WM_CHECK_DONE => {
                    let manual = l != 0;
                    update_tooltip(hwnd);
                    refresh_gui();
                    if gui_visible() {
                        let st = STATE.lock().unwrap().clone();
                        if w == 1 {
                            gui_log_append(
                                gui_hwnd(),
                                &trf("新版 {} がある (現在 {})", "New version {} available (current {})", &[st.latest.clone(), st.current.clone()]),
                            );
                        } else if w == 0 {
                            gui_log_append(
                                gui_hwnd(),
                                &trf("チェック完了: {} {} は最新版", "Check complete: {} {} is up to date", &[st.gpu.clone(), st.current.clone()]),
                            );
                        } else if w == 2 {
                            gui_log_append(gui_hwnd(), &trf("チェック失敗: {}", "Check failed: {}", &[st.status.clone()]));
                        }
                    }
                    let st = STATE.lock().unwrap().clone();
                    match w {
                        1 => {
                            let last = fs::read_to_string(last_notified_path()).ok();
                            if (manual && !gui_visible())
                                || should_notify(last.as_deref(), &st.latest)
                            {
                                balloon(
                                    hwnd,
                                    &trf("NVIDIAドライバー {} が出てる", "NVIDIA driver {} is available", &[st.latest.clone()]),
                                    &trf(
                                        "{}: {} → {}。クリックで開く。",
                                        "{}: {} -> {}. Click to open.",
                                        &[st.gpu.clone(), st.current.clone(), st.latest.clone()],
                                    ),
                                );
                                let _ = fs::write(last_notified_path(), &st.latest);
                            }
                        }
                        0 => {
                            if manual && !gui_visible() {
                                balloon(
                                    hwnd,
                                    tr("最新版です", "Up to date"),
                                    &trf("{} ドライバー {}", "{} driver {}", &[st.gpu.clone(), st.current.clone()]),
                                );
                            }
                        }
                        _ => {
                            if manual && !gui_visible() {
                                balloon(hwnd, tr("チェック失敗", "Check failed"), &st.status);
                            }
                        }
                    }
                    if !gui_visible() {
                        trim_working_set();
                    }
                    0
                }
                WM_CLOSE => {
                    DestroyWindow(hwnd);
                    0
                }
                WM_DESTROY => {
                    let mut data = notify_data(hwnd);
                    Shell_NotifyIconW(NIM_DELETE, &mut data);
                    let icon = TRAY_ICON.swap(0, Ordering::SeqCst) as Hicon;
                    if !icon.is_null() {
                        DestroyIcon(icon);
                    }
                    PostQuitMessage(0);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, w, l),
            }
        }
    }

    // -----------------------------------------------------------------------
    // GUI window
    // -----------------------------------------------------------------------

    const WM_REQUEST_SHOW: u32 = WM_APP + 4;
    const WM_GUI_LOG: u32 = WM_APP + 10;
    const WM_GUI_PROGRESS: u32 = WM_APP + 11;
    const WM_GUI_DONE: u32 = WM_APP + 12;
    const ID_OPEN: usize = 1005;
    const IDC_GPU: i32 = 2001;
    const IDC_VER: i32 = 2002;
    const IDC_STATUS: i32 = 2003;
    const IDC_LOG: i32 = 2010;
    const IDC_PROGRESS: i32 = 2011;
    const IDC_BTN_CHECK: i32 = 2021;
    const IDC_BTN_UPDATE: i32 = 2022;
    const IDC_BTN_DETAILS: i32 = 2023;
    const IDC_CHK_STUDIO: i32 = 2031;
    const IDC_CHK_CLEAN: i32 = 2032;
    const IDC_CHK_HDAUDIO: i32 = 2033;
    const IDC_CHK_PHYSX: i32 = 2034;
    const GUI_CLASS: &str = "nvupMainWindow";

    static GUI_HWND: AtomicUsize = AtomicUsize::new(0);
    static GUI_BUSY: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    #[repr(C)]
    struct InitCommonControlsEx {
        dw_size: u32,
        dw_icc: u32,
    }

    #[link(name = "user32")]
    extern "system" {
        fn ShowWindow(hwnd: Hwnd, cmd: i32) -> i32;
        fn SetWindowTextW(hwnd: Hwnd, text: *const u16) -> i32;
        fn SendMessageW(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
        fn GetDlgItem(hwnd: Hwnd, id: i32) -> Hwnd;
        fn EnableWindow(hwnd: Hwnd, enable: i32) -> i32;
        fn IsDlgButtonChecked(hwnd: Hwnd, id: i32) -> u32;
        fn CreateFontW(
            height: i32,
            width: i32,
            escapement: i32,
            orientation: i32,
            weight: i32,
            italic: u32,
            underline: u32,
            strikeout: u32,
            charset: u32,
            out_precision: u32,
            clip_precision: u32,
            quality: u32,
            pitch_and_family: u32,
            face: *const u16,
        ) -> *mut c_void;
        fn IsWindowVisible(hwnd: Hwnd) -> i32;
        fn GetDpiForSystem() -> u32;
        fn SetProcessDpiAwarenessContext(value: *mut c_void) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn SetBkMode(dc: *mut c_void, mode: i32) -> i32;
        fn GetStockObject(obj: i32) -> *mut c_void;
    }

    #[link(name = "psapi")]
    extern "system" {
        fn EmptyWorkingSet(process: *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
    }

    /// Return idle pages to the OS; resident footprint drops to a few MB
    /// while waiting in the tray (pages fault back in on next use).
    fn trim_working_set() {
        unsafe { EmptyWorkingSet(GetCurrentProcess()) };
    }

    #[link(name = "comctl32")]
    extern "system" {
        fn InitCommonControlsEx(icc: *const InitCommonControlsEx) -> i32;
    }

    fn gui_hwnd() -> Hwnd {
        GUI_HWND.load(Ordering::SeqCst) as Hwnd
    }

    fn gui_visible() -> bool {
        let h = gui_hwnd();
        !h.is_null() && unsafe { IsWindowVisible(h) } != 0
    }

    fn set_text(hwnd: Hwnd, id: i32, text: &str) {
        unsafe {
            let ctrl = GetDlgItem(hwnd, id);
            if !ctrl.is_null() {
                SetWindowTextW(ctrl, wide(text).as_ptr());
            }
        }
    }

    fn set_enabled(hwnd: Hwnd, id: i32, enabled: bool) {
        unsafe {
            let ctrl = GetDlgItem(hwnd, id);
            if !ctrl.is_null() {
                EnableWindow(ctrl, enabled as i32);
            }
        }
    }

    fn is_checked(_hwnd: Hwnd, id: i32) -> bool {
        checkbox_state(id).load(Ordering::SeqCst)
    }

    fn refresh_gui() {
        let hwnd = gui_hwnd();
        if hwnd.is_null() {
            return;
        }
        let st = STATE.lock().unwrap().clone();
        set_text(
            hwnd,
            IDC_GPU,
            if st.gpu.is_empty() {
                tr("GPU: 検出中...", "GPU: detecting...")
            } else {
                &st.gpu
            },
        );
        let kind = if st.studio { "Studio" } else { "Game Ready" };
        set_text(
            hwnd,
            IDC_VER,
            &trf(
                "現在 {}  →  最新 {} ({})",
                "Current {}  ->  Latest {} ({})",
                &[
                    if st.current.is_empty() { "-".to_string() } else { st.current.clone() },
                    if st.latest.is_empty() { "-".to_string() } else { st.latest.clone() },
                    kind.to_string(),
                ],
            ),
        );
        let status = if st.checking {
            tr("チェック中...", "Checking...").to_string()
        } else if !st.status.is_empty() && st.latest.is_empty() {
            trf("エラー: {}", "Error: {}", &[st.status.clone()])
        } else if st.update {
            tr("⬆ 新しいドライバーがあります", "⬆ A new driver is available").to_string()
        } else if st.latest.is_empty() {
            tr("未チェック", "Not checked yet").to_string()
        } else {
            tr("✓ 最新版です", "✓ Up to date").to_string()
        };
        set_text(hwnd, IDC_STATUS, &status);
        unsafe {
            let ctrl = GetDlgItem(hwnd, IDC_STATUS);
            if !ctrl.is_null() {
                InvalidateRect(ctrl, std::ptr::null(), 1);
            }
        }
        set_text(
            hwnd,
            IDC_BTN_UPDATE,
            if st.update {
                tr("アップデートする", "Update")
            } else {
                tr("再インストール", "Reinstall")
            },
        );
        let busy = GUI_BUSY.load(Ordering::SeqCst);
        set_enabled(hwnd, IDC_BTN_CHECK, !busy && !st.checking);
        set_enabled(hwnd, IDC_BTN_UPDATE, !busy);
        set_enabled(hwnd, IDC_BTN_DETAILS, !st.details_url.is_empty());
        unsafe {
            if busy || st.checking {
                SetTimer(hwnd, 99, 40, None);
            } else {
                KillTimer(hwnd, 99);
            }
            // RDW_INVALIDATE | RDW_ALLCHILDREN
            RedrawWindow(hwnd, std::ptr::null(), std::ptr::null_mut(), 0x0081);
        }
    }

    fn gui_log_append(hwnd: Hwnd, line: &str) {
        unsafe {
            let edit = GetDlgItem(hwnd, IDC_LOG);
            if edit.is_null() {
                return;
            }
            let len = SendMessageW(edit, 0x000E, 0, 0); // WM_GETTEXTLENGTH
            SendMessageW(edit, 0x00B1, len as usize, len); // EM_SETSEL
            let text = format!("{line}\r\n");
            SendMessageW(edit, 0x00C2, 0, wide(&text).as_ptr() as isize); // EM_REPLACESEL
            SendMessageW(edit, 0x00B7, 0, 0); // EM_SCROLLCARET
            InvalidateRect(edit, std::ptr::null(), 0);
        }
    }

    fn post_log(hwnd: Hwnd, line: String) {
        let ptr = Box::into_raw(Box::new(line));
        let ok = unsafe { PostMessageW(hwnd, WM_GUI_LOG, 0, ptr as isize) };
        if ok == 0 {
            unsafe { drop(Box::from_raw(ptr)) };
        }
    }

    fn make_font(pt: i32, bold: bool, dpi: u32) -> *mut c_void {
        let height = -(pt * dpi as i32) / 72;
        unsafe {
            CreateFontW(
                height,
                0,
                0,
                0,
                if bold { 700 } else { 400 },
                0,
                0,
                0,
                1, // DEFAULT_CHARSET
                0,
                0,
                5, // CLEARTYPE_QUALITY
                0,
                wide(ui_font_family()).as_ptr(),
            )
        }
    }

    fn add_control(
        parent: Hwnd,
        class: &str,
        text: &str,
        style: u32,
        ex_style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        id: i32,
        font: *mut c_void,
        dpi: u32,
    ) -> Hwnd {
        let s = |v: i32| v * dpi as i32 / 96;
        unsafe {
            let ctrl = CreateWindowExW(
                ex_style,
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                0x4000_0000 | 0x1000_0000 | style, // WS_CHILD | WS_VISIBLE
                s(x),
                s(y),
                s(w),
                s(h),
                parent,
                id as usize as Hmenu,
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null_mut(),
            );
            if !ctrl.is_null() && !font.is_null() {
                SendMessageW(ctrl, 0x0030, font as usize, 1); // WM_SETFONT
            }
            ctrl
        }
    }

    // -----------------------------------------------------------------------
    // Windows 7 / Aero styling
    // -----------------------------------------------------------------------

    const IDC_TITLE: i32 = 2004;
    const IDC_SUB: i32 = 2005;
    static HOVER_ID: std::sync::atomic::AtomicI32 =
        std::sync::atomic::AtomicI32::new(0);
    static GUI_DPI: AtomicU32 = AtomicU32::new(96);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Rect {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct PaintStruct {
        hdc: *mut c_void,
        erase: i32,
        rc_paint: Rect,
        restore: i32,
        inc_update: i32,
        reserved: [u8; 32],
    }

    #[repr(C)]
    struct DrawItemStruct {
        ctl_type: u32,
        ctl_id: u32,
        item_id: u32,
        item_action: u32,
        item_state: u32,
        hwnd_item: Hwnd,
        hdc: *mut c_void,
        rc_item: Rect,
        item_data: usize,
    }

    #[repr(C)]
    struct TriVertex {
        x: i32,
        y: i32,
        red: u16,
        green: u16,
        blue: u16,
        alpha: u16,
    }

    #[repr(C)]
    struct GradientRect {
        upper_left: u32,
        lower_right: u32,
    }

    #[repr(C)]
    struct TrackMouseEventStruct {
        cb_size: u32,
        dw_flags: u32,
        hwnd_track: Hwnd,
        dw_hover_time: u32,
    }

    type SubclassProc =
        extern "system" fn(Hwnd, u32, usize, isize, usize, usize) -> isize;

    #[link(name = "user32")]
    extern "system" {
        fn BeginPaint(hwnd: Hwnd, ps: *mut PaintStruct) -> *mut c_void;
        fn EndPaint(hwnd: Hwnd, ps: *const PaintStruct) -> i32;
        fn GetClientRect(hwnd: Hwnd, rect: *mut Rect) -> i32;
        fn FillRect(dc: *mut c_void, rect: *const Rect, brush: *mut c_void) -> i32;
        fn DrawTextW(
            dc: *mut c_void,
            text: *const u16,
            count: i32,
            rect: *mut Rect,
            format: u32,
        ) -> i32;
        fn GetWindowTextW(hwnd: Hwnd, text: *mut u16, max: i32) -> i32;
        fn InvalidateRect(hwnd: Hwnd, rect: *const Rect, erase: i32) -> i32;
        fn DrawIconEx(
            dc: *mut c_void,
            x: i32,
            y: i32,
            icon: Hicon,
            w: i32,
            h: i32,
            step: u32,
            brush: *mut c_void,
            flags: u32,
        ) -> i32;
        fn SetTextColor(dc: *mut c_void, color: u32) -> u32;
        fn TrackMouseEvent(ev: *mut TrackMouseEventStruct) -> i32;
        fn GetDlgCtrlID(hwnd: Hwnd) -> i32;
        fn DrawFocusRect(dc: *mut c_void, rect: *const Rect) -> i32;
        fn RedrawWindow(hwnd: Hwnd, rect: *const Rect, rgn: *mut c_void, flags: u32) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(color: u32) -> *mut c_void;
        fn CreatePen(style: i32, width: i32, color: u32) -> *mut c_void;
        fn SelectObject(dc: *mut c_void, obj: *mut c_void) -> *mut c_void;
        fn RoundRect(
            dc: *mut c_void,
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            w: i32,
            h: i32,
        ) -> i32;
        fn Ellipse(dc: *mut c_void, left: i32, top: i32, right: i32, bottom: i32) -> i32;
        fn CreateRoundRectRgn(
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            w: i32,
            h: i32,
        ) -> *mut c_void;
        fn SelectClipRgn(dc: *mut c_void, rgn: *mut c_void) -> i32;
    }

    #[link(name = "msimg32")]
    extern "system" {
        fn GradientFill(
            dc: *mut c_void,
            vertices: *const TriVertex,
            num_vertices: u32,
            mesh: *const GradientRect,
            num_mesh: u32,
            mode: u32,
        ) -> i32;
    }

    #[link(name = "comctl32")]
    extern "system" {
        fn SetWindowSubclass(
            hwnd: Hwnd,
            proc: SubclassProc,
            id: usize,
            ref_data: usize,
        ) -> i32;
        fn DefSubclassProc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize;
    }

    fn rgb(r: u32, g: u32, b: u32) -> u32 {
        r | (g << 8) | (b << 16)
    }

    fn fill_gradient(dc: *mut c_void, rect: Rect, top: u32, bottom: u32) {
        let v = |x: i32, y: i32, c: u32| TriVertex {
            x,
            y,
            red: ((c & 0xff) << 8) as u16,
            green: (((c >> 8) & 0xff) << 8) as u16,
            blue: (((c >> 16) & 0xff) << 8) as u16,
            alpha: 0xffff,
        };
        let verts = [
            v(rect.left, rect.top, top),
            v(rect.right, rect.bottom, bottom),
        ];
        let mesh = GradientRect {
            upper_left: 0,
            lower_right: 1,
        };
        unsafe {
            GradientFill(dc, verts.as_ptr(), 2, &mesh, 1, 1); // GRADIENT_FILL_RECT_V
        }
    }

    // -----------------------------------------------------------------------
    // Windows 7 Aero glass frame (custom non-client area)
    // -----------------------------------------------------------------------

    static CAPTION_HOVER: std::sync::atomic::AtomicI32 =
        std::sync::atomic::AtomicI32::new(0); // 1 = minimize, 2 = close
    static CAPTION_PRESSED: std::sync::atomic::AtomicI32 =
        std::sync::atomic::AtomicI32::new(0);
    static GUI_ACTIVE: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(true);

    #[repr(C)]
    struct Margins {
        left: i32,
        right: i32,
        top: i32,
        bottom: i32,
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmExtendFrameIntoClientArea(hwnd: Hwnd, margins: *const Margins) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn ScreenToClient(hwnd: Hwnd, pt: *mut Point) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn MoveToEx(dc: *mut c_void, x: i32, y: i32, old: *mut Point) -> i32;
        fn LineTo(dc: *mut c_void, x: i32, y: i32) -> i32;
    }

    fn cached_brush(slot: &AtomicUsize, color: u32) -> isize {
        let existing = slot.load(Ordering::SeqCst);
        if existing != 0 {
            return existing as isize;
        }
        let brush = unsafe { CreateSolidBrush(color) } as usize;
        let _ = slot.compare_exchange(0, brush, Ordering::SeqCst, Ordering::SeqCst);
        slot.load(Ordering::SeqCst) as isize
    }

    static BRUSH_WHITE: AtomicUsize = AtomicUsize::new(0);
    static BRUSH_BANNER: AtomicUsize = AtomicUsize::new(0);

    fn caption_button_rects(hwnd: Hwnd) -> (Rect, Rect) {
        // (minimize, close) in client coordinates, Win7 proportions.
        let dpi = GUI_DPI.load(Ordering::SeqCst).max(96);
        let s = |v: i32| v * dpi as i32 / 96;
        let mut client = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        unsafe { GetClientRect(hwnd, &mut client) };
        let close = Rect {
            left: client.right - s(53),
            top: 0,
            right: client.right - s(8),
            bottom: s(20),
        };
        let minimize = Rect {
            left: close.left - s(29),
            top: 0,
            right: close.left - s(1),
            bottom: s(20),
        };
        (minimize, close)
    }

    fn point_in(pt: Point, rc: Rect) -> bool {
        pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom
    }

    fn draw_caption_button(dc: *mut c_void, rc: Rect, kind: i32) {
        unsafe {
            let hover = CAPTION_HOVER.load(Ordering::SeqCst) == kind;
            let pressed = CAPTION_PRESSED.load(Ordering::SeqCst) == kind;
            let active = GUI_ACTIVE.load(Ordering::SeqCst);
            let (top, bottom, border) = if kind == 2 {
                // Close: glossy red
                if pressed {
                    (rgb(0xD9, 0x8A, 0x7E), rgb(0xA8, 0x38, 0x2E), rgb(0x7A, 0x2A, 0x22))
                } else if hover {
                    (rgb(0xF4, 0xBE, 0xAC), rgb(0xE0, 0x6A, 0x4E), rgb(0x8C, 0x3A, 0x2A))
                } else if active {
                    (rgb(0xE8, 0xA1, 0x9A), rgb(0xC7, 0x50, 0x46), rgb(0x8C, 0x3A, 0x2A))
                } else {
                    (rgb(0xD8, 0xC4, 0xC2), rgb(0xB8, 0x9A, 0x98), rgb(0x8C, 0x7A, 0x78))
                }
            } else if pressed {
                (rgb(0xB9, 0xD2, 0xEA), rgb(0x84, 0xAC, 0xD2), rgb(0x4A, 0x68, 0x88))
            } else if hover {
                (rgb(0xEE, 0xF6, 0xFF), rgb(0xB4, 0xD4, 0xF2), rgb(0x3C, 0x7F, 0xB1))
            } else if active {
                (rgb(0xDC, 0xE9, 0xF5), rgb(0xA9, 0xC2, 0xDC), rgb(0x5A, 0x73, 0x8C))
            } else {
                (rgb(0xE4, 0xEA, 0xF0), rgb(0xC4, 0xD2, 0xDE), rgb(0x8A, 0x9A, 0xAA))
            };
            // Rounded bottom corners only: clip with a rect shifted up.
            let rgn = CreateRoundRectRgn(rc.left, rc.top - 6, rc.right, rc.bottom, 7, 7);
            SelectClipRgn(dc, rgn);
            fill_gradient(dc, rc, top, bottom);
            let shine = Rect {
                left: rc.left,
                top: rc.top,
                right: rc.right,
                bottom: rc.top + (rc.bottom - rc.top) / 2,
            };
            fill_gradient(
                dc,
                shine,
                rgb(0xFF, 0xFF, 0xFF),
                if kind == 2 {
                    rgb(0xF0, 0xB8, 0xAC)
                } else {
                    rgb(0xE2, 0xEE, 0xF8)
                },
            );
            SelectClipRgn(dc, std::ptr::null_mut());
            DeleteObject(rgn);
            let pen = CreatePen(0, 1, border);
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, GetStockObject(5));
            RoundRect(dc, rc.left, rc.top - 6, rc.right, rc.bottom, 7, 7);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(pen);
            // Glyph.
            let dpi = GUI_DPI.load(Ordering::SeqCst).max(96);
            let s = |v: i32| v * dpi as i32 / 96;
            let cx = (rc.left + rc.right) / 2;
            let cy = (rc.top + rc.bottom) / 2 + s(1);
            let glyph_pen = CreatePen(0, s(2).max(2), rgb(0xFF, 0xFF, 0xFF));
            let old_pen = SelectObject(dc, glyph_pen);
            if kind == 2 {
                let r = s(4).max(3);
                MoveToEx(dc, cx - r, cy - r, std::ptr::null_mut());
                LineTo(dc, cx + r + 1, cy + r + 1);
                MoveToEx(dc, cx + r, cy - r, std::ptr::null_mut());
                LineTo(dc, cx - r - 1, cy + r + 1);
            } else {
                let r = s(5).max(4);
                MoveToEx(dc, cx - r, cy + s(3), std::ptr::null_mut());
                LineTo(dc, cx + r + 1, cy + s(3));
            }
            SelectObject(dc, old_pen);
            DeleteObject(glyph_pen);
        }
    }

    fn paint_gui(hwnd: Hwnd) {
        unsafe {
            let mut ps: PaintStruct = std::mem::zeroed();
            let dc = BeginPaint(hwnd, &mut ps);
            if dc.is_null() {
                return;
            }
            let dpi = GUI_DPI.load(Ordering::SeqCst).max(96);
            let s = |v: i32| v * dpi as i32 / 96;
            let active = GUI_ACTIVE.load(Ordering::SeqCst);
            let mut client = Rect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            GetClientRect(hwnd, &mut client);
            // Aero glass frame over the whole window.
            if active {
                fill_gradient(dc, client, rgb(0xBC, 0xD4, 0xEC), rgb(0x7E, 0xA6, 0xCC));
            } else {
                fill_gradient(dc, client, rgb(0xD8, 0xE2, 0xEC), rgb(0xB4, 0xC4, 0xD4));
            }
            // Inner client area background (inset by the glass border).
            let inner = Rect {
                left: s(8),
                top: s(92),
                right: client.right - s(8),
                bottom: client.bottom - s(8),
            };
            fill_gradient(dc, inner, rgb(0xEA, 0xF1, 0xF8), rgb(0xC3, 0xD5, 0xEA));
            // Header banner below the caption row.
            let banner = Rect {
                left: s(8),
                top: s(28),
                right: client.right - s(8),
                bottom: s(92),
            };
            fill_gradient(dc, banner, rgb(0x24, 0x50, 0x7E), rgb(0x5B, 0x93, 0xC9));
            let hollow = GetStockObject(5); // HOLLOW_BRUSH
            for (color, off) in [(rgb(0x7E, 0xAC, 0xD8), 0), (rgb(0x68, 0x99, 0xC8), 30)] {
                let pen = CreatePen(0, s(2).max(1), color);
                let old_pen = SelectObject(dc, pen);
                let old_brush = SelectObject(dc, hollow);
                Ellipse(dc, s(-212), s(-82 + off), s(528), s(138 + off));
                SelectObject(dc, old_pen);
                SelectObject(dc, old_brush);
                DeleteObject(pen);
            }
            // White content panel with rounded corners.
            let panel_brush = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
            let panel_pen = CreatePen(0, 1, rgb(0x9D, 0xB4, 0xCC));
            let old_brush = SelectObject(dc, panel_brush);
            let old_pen = SelectObject(dc, panel_pen);
            RoundRect(
                dc,
                s(20),
                s(104),
                client.right - s(20),
                client.bottom - s(20),
                s(10),
                s(10),
            );
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            DeleteObject(panel_brush);
            DeleteObject(panel_pen);
            // Options group box (painted; native group box can go black).
            {
                let gb_pen = CreatePen(0, 1, rgb(0xB8, 0xC6, 0xD6));
                let old_pen = SelectObject(dc, gb_pen);
                let old_brush = SelectObject(dc, hollow);
                RoundRect(dc, s(32), s(214), client.right - s(48), s(272), s(6), s(6));
                SelectObject(dc, old_pen);
                SelectObject(dc, old_brush);
                DeleteObject(gb_pen);
                let label_bg = Rect {
                    left: s(42),
                    top: s(206),
                    right: s(104),
                    bottom: s(222),
                };
                let white = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
                FillRect(dc, &label_bg, white);
                DeleteObject(white);
                let gb_font = make_font(9, false, dpi);
                let old_font = SelectObject(dc, gb_font);
                SetBkMode(dc, 1);
                SetTextColor(dc, rgb(0x1E, 0x39, 0x5B));
                let mut rc = Rect {
                    left: s(46),
                    top: s(206),
                    right: s(104),
                    bottom: s(222),
                };
                DrawTextW(dc, wide(tr("オプション", "Options")).as_ptr(), -1, &mut rc, 0x0004 | 0x0020);
                SelectObject(dc, old_font);
                DeleteObject(gb_font);
            }
            // Small icon + title in the caption row, with Win7 text glow.
            let icon = TRAY_ICON.load(Ordering::SeqCst) as Hicon;
            if !icon.is_null() {
                DrawIconEx(dc, s(12), s(6), icon, s(16), s(16), 0, std::ptr::null_mut(), 0x0003);
                DrawIconEx(dc, s(26), s(42), icon, s(36), s(36), 0, std::ptr::null_mut(), 0x0003);
            }
            let font = make_font(9, false, dpi);
            let old_font = SelectObject(dc, font);
            SetBkMode(dc, 1); // TRANSPARENT
            let title = wide(tr("nvup - NVIDIAドライバー更新", "nvup - NVIDIA driver update"));
            for (dx, dy, color) in [
                (1, 0, rgb(0xFF, 0xFF, 0xFF)),
                (-1, 0, rgb(0xFF, 0xFF, 0xFF)),
                (0, 1, rgb(0xFF, 0xFF, 0xFF)),
                (0, -1, rgb(0xFF, 0xFF, 0xFF)),
                (0, 0, rgb(0x1E, 0x39, 0x5B)),
            ] {
                SetTextColor(dc, color);
                let mut rc = Rect {
                    left: s(34) + dx,
                    top: s(5) + dy,
                    right: client.right - s(90),
                    bottom: s(26) + dy,
                };
                DrawTextW(dc, title.as_ptr(), -1, &mut rc, 0x0004 | 0x0020);
            }
            SelectObject(dc, old_font);
            DeleteObject(font);
            // Banner title + subtitle.
            SetTextColor(dc, rgb(0xFF, 0xFF, 0xFF));
            let title_font = make_font(20, true, dpi);
            let old_font = SelectObject(dc, title_font);
            let mut rc = Rect {
                left: s(72),
                top: s(34),
                right: s(320),
                bottom: s(68),
            };
            DrawTextW(dc, wide("nvup").as_ptr(), -1, &mut rc, 0x0020);
            SelectObject(dc, old_font);
            DeleteObject(title_font);
            let sub_font = make_font(9, false, dpi);
            let old_font = SelectObject(dc, sub_font);
            let mut rc = Rect {
                left: s(74),
                top: s(68),
                right: s(440),
                bottom: s(88),
            };
            DrawTextW(
                dc,
                wide(tr("NVIDIAドライバーをAppなしで更新", "Update the NVIDIA driver without the App")).as_ptr(),
                -1,
                &mut rc,
                0x0020,
            );
            SelectObject(dc, old_font);
            DeleteObject(sub_font);
            // Caption buttons.
            let (min_rc, close_rc) = caption_button_rects(hwnd);
            draw_caption_button(dc, min_rc, 1);
            draw_caption_button(dc, close_rc, 2);
            // Outer border + inner highlight.
            let border_pen = CreatePen(0, 1, rgb(0x2E, 0x4A, 0x66));
            let old_pen = SelectObject(dc, border_pen);
            let old_brush = SelectObject(dc, hollow);
            RoundRect(dc, 0, 0, client.right, client.bottom, s(10), s(10));
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(border_pen);
            EndPaint(hwnd, &ps);
        }
    }

    static CHK_STUDIO: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static CHK_CLEAN: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static CHK_HDAUDIO: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);
    static CHK_PHYSX: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    fn checkbox_state(id: i32) -> &'static std::sync::atomic::AtomicBool {
        match id {
            IDC_CHK_STUDIO => &CHK_STUDIO,
            IDC_CHK_CLEAN => &CHK_CLEAN,
            IDC_CHK_HDAUDIO => &CHK_HDAUDIO,
            _ => &CHK_PHYSX,
        }
    }

    /// Owner-drawn Aero checkbox (native themed checkboxes paint black
    /// backgrounds over our custom frame on some repaints).
    fn draw_aero_checkbox(item: &DrawItemStruct) {
        unsafe {
            let dc = item.hdc;
            let rc = item.rc_item;
            let dpi = GUI_DPI.load(Ordering::SeqCst).max(96);
            let s = |v: i32| v * dpi as i32 / 96;
            let white = CreateSolidBrush(rgb(0xFF, 0xFF, 0xFF));
            FillRect(dc, &rc, white);
            DeleteObject(white);
            let checked = checkbox_state(item.ctl_id as i32).load(Ordering::SeqCst);
            let hover = HOVER_ID.load(Ordering::SeqCst) == item.ctl_id as i32;
            let box_size = s(14).max(12);
            let bx = rc.left + s(2);
            let by = rc.top + (rc.bottom - rc.top - box_size) / 2;
            let box_rc = Rect {
                left: bx,
                top: by,
                right: bx + box_size,
                bottom: by + box_size,
            };
            fill_gradient(
                dc,
                box_rc,
                if hover { rgb(0xE8, 0xF3, 0xFC) } else { rgb(0xFF, 0xFF, 0xFF) },
                if hover { rgb(0xC4, 0xDE, 0xF4) } else { rgb(0xE2, 0xEA, 0xF4) },
            );
            let pen = CreatePen(
                0,
                1,
                if hover { rgb(0x3C, 0x7F, 0xB1) } else { rgb(0x7A, 0x8F, 0xA6) },
            );
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, GetStockObject(5));
            RoundRect(dc, box_rc.left, box_rc.top, box_rc.right, box_rc.bottom, 3, 3);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(pen);
            if checked {
                let check_pen = CreatePen(0, s(2).max(2), rgb(0x2E, 0x7A, 0x1E));
                let old_pen = SelectObject(dc, check_pen);
                MoveToEx(dc, bx + s(3), by + box_size / 2, std::ptr::null_mut());
                LineTo(dc, bx + box_size / 2 - s(1), by + box_size - s(3));
                LineTo(dc, bx + box_size - s(2), by + s(3));
                SelectObject(dc, old_pen);
                DeleteObject(check_pen);
            }
            let mut buf = [0u16; 128];
            let n = GetWindowTextW(item.hwnd_item, buf.as_mut_ptr(), 128);
            let font = SendMessageW(item.hwnd_item, 0x0031, 0, 0) as *mut c_void;
            let old_font = if font.is_null() {
                std::ptr::null_mut()
            } else {
                SelectObject(dc, font)
            };
            SetBkMode(dc, 1);
            SetTextColor(dc, rgb(0x1E, 0x39, 0x5B));
            let mut text_rc = Rect {
                left: bx + box_size + s(6),
                top: rc.top,
                right: rc.right,
                bottom: rc.bottom,
            };
            DrawTextW(dc, buf.as_ptr(), n, &mut text_rc, 0x0004 | 0x0020);
            if !old_font.is_null() {
                SelectObject(dc, old_font);
            }
            if item.item_state & 0x0010 != 0 {
                DrawFocusRect(dc, &rc);
            }
        }
    }

    fn draw_aero_button(item: &DrawItemStruct) {
        unsafe {
            let dc = item.hdc;
            let rc = item.rc_item;
            let disabled = item.item_state & 0x0004 != 0;
            let pressed = item.item_state & 0x0001 != 0;
            let focused = item.item_state & 0x0010 != 0;
            let is_default = item.ctl_id as i32 == IDC_BTN_UPDATE;
            let hover = HOVER_ID.load(Ordering::SeqCst) == item.ctl_id as i32;
            let (top, bottom, border) = if disabled {
                (rgb(0xF4, 0xF4, 0xF4), rgb(0xE4, 0xE4, 0xE4), rgb(0xB8, 0xC2, 0xCC))
            } else if pressed {
                (rgb(0xC9, 0xE2, 0xF5), rgb(0x9E, 0xC6, 0xE8), rgb(0x2F, 0x6F, 0xAE))
            } else if hover {
                (rgb(0xEE, 0xF7, 0xFF), rgb(0xB9, 0xDC, 0xF7), rgb(0x3C, 0x7F, 0xB1))
            } else if is_default {
                (rgb(0xE9, 0xF4, 0xFD), rgb(0xBE, 0xDB, 0xF4), rgb(0x2F, 0x6F, 0xAE))
            } else {
                (rgb(0xFD, 0xFE, 0xFF), rgb(0xD7, 0xE4, 0xF2), rgb(0x7A, 0x8F, 0xA6))
            };
            // Hover glow.
            if hover && !disabled {
                let glow_pen = CreatePen(0, 3, rgb(0xB5, 0xDC, 0xF5));
                let old_pen = SelectObject(dc, glow_pen);
                let old_brush = SelectObject(dc, GetStockObject(5));
                RoundRect(dc, rc.left, rc.top, rc.right, rc.bottom, 8, 8);
                SelectObject(dc, old_pen);
                SelectObject(dc, old_brush);
                DeleteObject(glow_pen);
            }
            let inset = Rect {
                left: rc.left + 1,
                top: rc.top + 1,
                right: rc.right - 1,
                bottom: rc.bottom - 1,
            };
            let rgn = CreateRoundRectRgn(inset.left, inset.top, inset.right, inset.bottom, 7, 7);
            SelectClipRgn(dc, rgn);
            fill_gradient(dc, inset, top, bottom);
            // Glass shine on the upper half.
            let shine = Rect {
                left: inset.left,
                top: inset.top,
                right: inset.right,
                bottom: inset.top + (inset.bottom - inset.top) / 2,
            };
            fill_gradient(
                dc,
                shine,
                rgb(0xFF, 0xFF, 0xFF),
                if hover {
                    rgb(0xC4, 0xE2, 0xF7)
                } else {
                    rgb(0xE4, 0xEE, 0xF8)
                },
            );
            SelectClipRgn(dc, std::ptr::null_mut());
            DeleteObject(rgn);
            let pen = CreatePen(0, 1, border);
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, GetStockObject(5));
            RoundRect(dc, inset.left, inset.top, inset.right, inset.bottom, 7, 7);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(pen);
            // Label.
            let mut buf = [0u16; 128];
            let n = GetWindowTextW(item.hwnd_item, buf.as_mut_ptr(), 128);
            let font = SendMessageW(item.hwnd_item, 0x0031, 0, 0) as *mut c_void;
            let old_font = if font.is_null() {
                std::ptr::null_mut()
            } else {
                SelectObject(dc, font)
            };
            SetBkMode(dc, 1); // TRANSPARENT
            SetTextColor(
                dc,
                if disabled {
                    rgb(0x8A, 0x94, 0x9E)
                } else {
                    rgb(0x1E, 0x39, 0x5B)
                },
            );
            let mut text_rc = rc;
            DrawTextW(
                dc,
                buf.as_ptr(),
                n,
                &mut text_rc,
                0x0001 | 0x0004 | 0x0020, // CENTER | VCENTER | SINGLELINE
            );
            if !old_font.is_null() {
                SelectObject(dc, old_font);
            }
            if focused && !disabled {
                let fr = Rect {
                    left: rc.left + 4,
                    top: rc.top + 4,
                    right: rc.right - 4,
                    bottom: rc.bottom - 4,
                };
                DrawFocusRect(dc, &fr);
            }
        }
    }

    extern "system" fn button_subclass(
        hwnd: Hwnd,
        msg: u32,
        w: usize,
        l: isize,
        _id: usize,
        _ref_data: usize,
    ) -> isize {
        unsafe {
            match msg {
                0x0200 => {
                    // WM_MOUSEMOVE
                    let id = GetDlgCtrlID(hwnd);
                    if HOVER_ID.swap(id, Ordering::SeqCst) != id {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    let mut ev = TrackMouseEventStruct {
                        cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                        dw_flags: 0x0000_0002, // TME_LEAVE
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    TrackMouseEvent(&mut ev);
                }
                0x02A3 => {
                    // WM_MOUSELEAVE
                    let id = GetDlgCtrlID(hwnd);
                    if HOVER_ID
                        .compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst)
                        .is_ok()
                    {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                _ => {}
            }
            DefSubclassProc(hwnd, msg, w, l)
        }
    }

    static GUI_PROGRESS: AtomicU32 = AtomicU32::new(0);
    static ANIM_OFFSET: AtomicU32 = AtomicU32::new(0);

    /// Windows 7 progress bar: segmented glossy green blocks on a pale
    /// inset track, with a moving shine while work is running and a
    /// marquee sweep while checking.
    fn draw_win7_progress(item: &DrawItemStruct) {
        unsafe {
            let dc = item.hdc;
            let rc = item.rc_item;
            let dpi = GUI_DPI.load(Ordering::SeqCst).max(96);
            let s = |v: i32| v * dpi as i32 / 96;
            // Track.
            let track = Rect {
                left: rc.left + 1,
                top: rc.top + 1,
                right: rc.right - 1,
                bottom: rc.bottom - 1,
            };
            let rgn = CreateRoundRectRgn(track.left, track.top, track.right, track.bottom, 5, 5);
            SelectClipRgn(dc, rgn);
            fill_gradient(dc, track, rgb(0xF4, 0xF7, 0xFB), rgb(0xDB, 0xE4, 0xEF));
            // Inset shadow along the top edge.
            let shadow = Rect {
                left: track.left,
                top: track.top,
                right: track.right,
                bottom: track.top + s(3).max(2),
            };
            fill_gradient(dc, shadow, rgb(0xC9, 0xD4, 0xE2), rgb(0xE8, 0xEE, 0xF5));
            let busy = GUI_BUSY.load(Ordering::SeqCst);
            let checking = STATE.lock().unwrap().checking;
            let pct = GUI_PROGRESS.load(Ordering::SeqCst).min(100) as i32;
            let inner_w = track.right - track.left - s(4);
            let (fill_left, fill_w) = if busy {
                (track.left + s(2), inner_w * pct / 100)
            } else if checking {
                // Marquee: a quarter-width group of blocks sweeping across.
                let span = inner_w + inner_w / 4;
                let pos = (ANIM_OFFSET.load(Ordering::SeqCst) as i32 * s(3)) % span.max(1);
                (track.left + s(2) + pos - inner_w / 4, inner_w / 4)
            } else if pct > 0 {
                (track.left + s(2), inner_w * pct / 100)
            } else {
                (track.left + s(2), 0)
            };
            if fill_w > 0 {
                let block_w = s(12).max(8);
                let gap = s(2).max(1);
                let top = track.top + s(2);
                let bottom = track.bottom - s(2);
                let mut x = fill_left;
                // Align blocks to a fixed grid so the marquee slides cleanly.
                let grid_origin = track.left + s(2);
                if x > grid_origin {
                    x = grid_origin + ((x - grid_origin) / (block_w + gap)) * (block_w + gap);
                }
                while x < fill_left + fill_w {
                    let bx1 = x.max(track.left + s(2));
                    let bx2 = (x + block_w).min(fill_left + fill_w).min(track.right - s(2));
                    if bx2 > bx1 {
                        let block = Rect {
                            left: bx1,
                            top,
                            right: bx2,
                            bottom,
                        };
                        fill_gradient(dc, block, rgb(0xB7, 0xE3, 0x7E), rgb(0x57, 0xA6, 0x27));
                        // Glossy upper half.
                        let gloss = Rect {
                            left: bx1,
                            top,
                            right: bx2,
                            bottom: top + (bottom - top) / 2,
                        };
                        fill_gradient(dc, gloss, rgb(0xE4, 0xF7, 0xC8), rgb(0xA9, 0xDC, 0x74));
                    }
                    x += block_w + gap;
                }
                // Moving shine band across the filled area while busy.
                if busy {
                    let shine_w = s(90);
                    let span = fill_w + shine_w;
                    if span > 0 {
                        let pos = (ANIM_OFFSET.load(Ordering::SeqCst) as i32 * s(4)) % span;
                        let sx = fill_left + pos - shine_w;
                        for i in 0..6 {
                            let stripe = Rect {
                                left: sx + shine_w * i / 6,
                                top,
                                right: sx + shine_w * (i + 1) / 6,
                                bottom,
                            };
                            let clipped = Rect {
                                left: stripe.left.max(fill_left),
                                top,
                                right: stripe.right.min(fill_left + fill_w),
                                bottom,
                            };
                            if clipped.right > clipped.left {
                                let level = [0xC9u32, 0xD9, 0xE9, 0xE9, 0xD9, 0xC9][i as usize];
                                fill_gradient(
                                    dc,
                                    clipped,
                                    rgb(level, 0xF2, 0xB8),
                                    rgb(0x8F, 0xC9, 0x52),
                                );
                            }
                        }
                    }
                }
            }
            SelectClipRgn(dc, std::ptr::null_mut());
            DeleteObject(rgn);
            // Border.
            let pen = CreatePen(0, 1, rgb(0x8E, 0x9A, 0xAF));
            let old_pen = SelectObject(dc, pen);
            let old_brush = SelectObject(dc, GetStockObject(5));
            RoundRect(dc, track.left, track.top, track.right, track.bottom, 5, 5);
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            DeleteObject(pen);
        }
    }

    fn set_gui_progress(pct: u32) {
        GUI_PROGRESS.store(pct.min(100), Ordering::SeqCst);
        let hwnd = gui_hwnd();
        if !hwnd.is_null() {
            unsafe {
                let bar = GetDlgItem(hwnd, IDC_PROGRESS);
                if !bar.is_null() {
                    InvalidateRect(bar, std::ptr::null(), 0);
                }
            }
        }
    }

    fn create_gui() -> Hwnd {
        unsafe {
            let icc = InitCommonControlsEx {
                dw_size: std::mem::size_of::<InitCommonControlsEx>() as u32,
                dw_icc: 0x20, // ICC_PROGRESS_CLASS
            };
            InitCommonControlsEx(&icc);
            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = wide(GUI_CLASS);
            let cls = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: Some(gui_wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: instance,
                h_icon: TRAY_ICON.load(Ordering::SeqCst) as Hicon,
                h_cursor: LoadCursorW(std::ptr::null_mut(), 32512usize as *const u16),
                hbr_background: std::ptr::null_mut(), // painted in WM_PAINT
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: TRAY_ICON.load(Ordering::SeqCst) as Hicon,
            };
            RegisterClassExW(&cls);
            let dpi = GetDpiForSystem().max(96);
            GUI_DPI.store(dpi, Ordering::SeqCst);
            let s = |v: i32| v * dpi as i32 / 96;
            let hwnd = CreateWindowExW(
                0x0004_0000, // WS_EX_APPWINDOW (taskbar button for popup frame)
                class_name.as_ptr(),
                wide(tr("nvup - NVIDIAドライバー更新", "nvup - NVIDIA driver update")).as_ptr(),
                // WS_POPUP | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN
                // (no WS_CAPTION: we draw the Aero frame ourselves)
                0x820A_0000,
                i32::MIN,    // CW_USEDEFAULT
                i32::MIN,
                s(576),
                s(544),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return hwnd;
            }
            GUI_HWND.store(hwnd as usize, Ordering::SeqCst);
            // 1px glass strip: DWM shadow + rounded corners, without
            // turning the whole client area into alpha-blended glass
            // (which breaks GDI control painting).
            let margins = Margins {
                left: 0,
                right: 0,
                top: 1,
                bottom: 0,
            };
            DwmExtendFrameIntoClientArea(hwnd, &margins);
            let font_title = make_font(20, true, dpi);
            let font = make_font(11, false, dpi);
            let font_status = make_font(13, true, dpi);
            let font_small = make_font(9, false, dpi);
            // Banner title text is painted in WM_PAINT (see paint_gui).
            let _ = font_title;
            // White panel content.
            add_control(hwnd, "STATIC", tr("GPU: 検出中...", "GPU: detecting..."), 0, 0, 32, 114, 496, 24, IDC_GPU, font, dpi);
            add_control(hwnd, "STATIC", "", 0, 0, 32, 142, 496, 24, IDC_VER, font, dpi);
            add_control(hwnd, "STATIC", tr("未チェック", "Not checked yet"), 0, 0, 32, 170, 496, 28, IDC_STATUS, font_status, dpi);
            // Owner-drawn Aero checkboxes (group box is painted in WM_PAINT)
            for (label, x, w, id) in [
                ("Studio", 46, 90, IDC_CHK_STUDIO),
                (tr("クリーン", "Clean"), 146, 100, IDC_CHK_CLEAN),
                ("HD Audio", 256, 110, IDC_CHK_HDAUDIO),
                ("PhysX", 376, 90, IDC_CHK_PHYSX),
            ] {
                let chk = add_control(hwnd, "BUTTON", label, 0x0B, 0, x, 230, w, 24, id, font, dpi);
                if !chk.is_null() {
                    SetWindowSubclass(chk, button_subclass, id as usize, 0);
                }
            }
            // BS_OWNERDRAW = 0x0B (Aero glass buttons, hover tracked by subclass)
            for (label, x, w, id) in [
                (tr("チェック", "Check"), 32, 120, IDC_BTN_CHECK),
                (tr("アップデートする", "Update"), 164, 180, IDC_BTN_UPDATE),
                (tr("リリース詳細", "Release details"), 356, 130, IDC_BTN_DETAILS),
            ] {
                let btn = add_control(hwnd, "BUTTON", label, 0x0B, 0, x, 278, w, 38, id, font, dpi);
                if !btn.is_null() {
                    SetWindowSubclass(btn, button_subclass, id as usize, 0);
                }
            }
            // SS_OWNERDRAW: Windows 7 segmented progress bar
            add_control(hwnd, "STATIC", "", 0x0D, 0, 32, 330, 496, 20, IDC_PROGRESS, font, dpi);
            // ES_MULTILINE | ES_READONLY | WS_VSCROLL | ES_AUTOVSCROLL, sunken edge
            add_control(
                hwnd,
                "EDIT",
                "",
                0x0004 | 0x0800 | 0x0020_0000 | 0x0040,
                0x0000_0200, // WS_EX_CLIENTEDGE
                32,
                358,
                496,
                104,
                IDC_LOG,
                font_small,
                dpi,
            );
            add_control(
                hwnd,
                "STATIC",
                tr("閉じてもトレイに常駐します。終了はトレイメニューから。", "Closing keeps nvup in the tray. Exit from the tray menu."),
                0,
                0,
                32,
                470,
                496,
                20,
                -1,
                font_small,
                dpi,
            );
            refresh_gui();
            hwnd
        }
    }

    pub fn show_gui() {
        let mut hwnd = gui_hwnd();
        if hwnd.is_null() {
            hwnd = create_gui();
            if hwnd.is_null() {
                return;
            }
        }
        unsafe {
            ShowWindow(hwnd, 9); // SW_RESTORE
            SetForegroundWindow(hwnd);
        }
        refresh_gui();
        let st = STATE.lock().unwrap().clone();
        if st.latest.is_empty() && !st.checking {
            let tray = TRAY_HWND.load(Ordering::SeqCst) as Hwnd;
            if !tray.is_null() {
                start_check(tray, false, is_checked(hwnd, IDC_CHK_STUDIO));
            }
        }
    }

    fn gui_update(hwnd: Hwnd) {
        if GUI_BUSY.swap(true, Ordering::SeqCst) {
            return;
        }
        let studio = is_checked(hwnd, IDC_CHK_STUDIO);
        let clean = is_checked(hwnd, IDC_CHK_CLEAN);
        let mut extra: Vec<String> = Vec::new();
        if is_checked(hwnd, IDC_CHK_HDAUDIO) {
            extra.push("hdaudio".into());
        }
        if is_checked(hwnd, IDC_CHK_PHYSX) {
            extra.push("physx".into());
        }
        set_gui_progress(0);
        refresh_gui();
        let hwnd_addr = hwnd as usize;
        std::thread::spawn(move || {
            let hwnd = hwnd_addr as Hwnd;
            let fail = |msg: String| {
                post_log(hwnd, trf("エラー: {}", "Error: {}", &[msg.clone()]));
                unsafe { PostMessageW(hwnd, WM_GUI_DONE, 1, 0) };
            };
            post_log(hwnd, tr("ドライバーを確認中...", "Checking driver...").into());
            let gpu = match detect_gpu() {
                Ok(g) => g,
                Err(e) => return fail(e),
            };
            let (psid, pfid) = match resolve_gpu_ids(&gpu.name) {
                Ok(ids) => ids,
                Err(e) => return fail(e),
            };
            let latest = match latest_driver(psid, pfid, studio) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            post_log(
                hwnd,
                trf(
                    "{}: 現在 {} → {} {} ({})",
                    "{}: current {} -> {} {} ({})",
                    &[
                        gpu.name.clone(),
                        gpu.driver_version.clone(),
                        if studio { "Studio".to_string() } else { "Game Ready".to_string() },
                        latest.version.clone(),
                        latest.file_size.clone(),
                    ],
                ),
            );
            post_log(hwnd, tr("ダウンロード中...", "Downloading...").into());
            let mut last_pct = 255u8;
            let installer = match download_with_progress(&latest.download_url, &mut |pct| {
                if pct != last_pct {
                    last_pct = pct;
                    unsafe { PostMessageW(hwnd, WM_GUI_PROGRESS, pct as usize, 0) };
                }
            }) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            match verify_signature(&installer) {
                Ok(subject) => post_log(hwnd, trf("署名検証OK: {}", "Signature OK: {}", &[subject.clone()])),
                Err(e) => {
                    let _ = fs::remove_file(&installer);
                    return fail(e);
                }
            }
            post_log(
                hwnd,
                tr("インストール中... (UACが出たら許可して。画面が一瞬暗くなることがある)", "Installing... (approve the UAC prompt; the screen may flicker)").into(),
            );
            match install_elevated(&installer, clean, &extra) {
                Ok(code) => {
                    if code == 0 || code == 1 {
                        let _ = fs::remove_file(&installer);
                    }
                    unsafe { PostMessageW(hwnd, WM_GUI_DONE, code as usize, 0) };
                }
                Err(e) => fail(e),
            }
        });
    }

    extern "system" fn gui_wnd_proc(hwnd: Hwnd, msg: u32, w: usize, l: isize) -> isize {
        unsafe {
            match msg {
                0x000F => {
                    // WM_PAINT
                    paint_gui(hwnd);
                    0
                }
                0x0014 => 1, // WM_ERASEBKGND: WM_PAINT covers everything
                0x0083 => {
                    // WM_NCCALCSIZE: client area covers the whole window
                    if w == 1 {
                        0
                    } else {
                        DefWindowProcW(hwnd, msg, w, l)
                    }
                }
                0x0084 => {
                    // WM_NCHITTEST
                    let mut pt = Point {
                        x: (l & 0xffff) as i16 as i32,
                        y: ((l >> 16) & 0xffff) as i16 as i32,
                    };
                    ScreenToClient(hwnd, &mut pt);
                    let dpi = GUI_DPI.load(Ordering::SeqCst).max(96);
                    let sc = |v: i32| v * dpi as i32 / 96;
                    let (min_rc, close_rc) = caption_button_rects(hwnd);
                    if point_in(pt, close_rc) {
                        20 // HTCLOSE
                    } else if point_in(pt, min_rc) {
                        8 // HTMINBUTTON
                    } else if pt.x < sc(32) && pt.y < sc(28) {
                        3 // HTSYSMENU
                    } else if pt.y < sc(92) {
                        2 // HTCAPTION (drag by the banner)
                    } else {
                        1 // HTCLIENT
                    }
                }
                0x00A0 => {
                    // WM_NCMOUSEMOVE
                    let hover = match w {
                        20 => 2,
                        8 => 1,
                        _ => 0,
                    };
                    if CAPTION_HOVER.swap(hover, Ordering::SeqCst) != hover {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    let mut ev = TrackMouseEventStruct {
                        cb_size: std::mem::size_of::<TrackMouseEventStruct>() as u32,
                        dw_flags: 0x0000_0012, // TME_NONCLIENT | TME_LEAVE
                        hwnd_track: hwnd,
                        dw_hover_time: 0,
                    };
                    TrackMouseEvent(&mut ev);
                    0
                }
                0x02A2 => {
                    // WM_NCMOUSELEAVE
                    if CAPTION_HOVER.swap(0, Ordering::SeqCst) != 0 {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                    0
                }
                0x00A1 => {
                    // WM_NCLBUTTONDOWN
                    let pressed = match w {
                        20 => 2,
                        8 => 1,
                        _ => 0,
                    };
                    if pressed != 0 {
                        CAPTION_PRESSED.store(pressed, Ordering::SeqCst);
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                        0
                    } else {
                        DefWindowProcW(hwnd, msg, w, l)
                    }
                }
                0x00A2 => {
                    // WM_NCLBUTTONUP
                    let pressed = CAPTION_PRESSED.swap(0, Ordering::SeqCst);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    if pressed == 2 && w == 20 {
                        PostMessageW(hwnd, WM_CLOSE, 0, 0);
                        0
                    } else if pressed == 1 && w == 8 {
                        ShowWindow(hwnd, 6); // SW_MINIMIZE
                        0
                    } else if w == 20 || w == 8 {
                        0
                    } else {
                        DefWindowProcW(hwnd, msg, w, l)
                    }
                }
                0x0086 => 1, // WM_NCACTIVATE: we paint the frame ourselves
                0x0006 => {
                    // WM_ACTIVATE
                    GUI_ACTIVE.store(w & 0xffff != 0, Ordering::SeqCst);
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    0
                }
                WM_TIMER => {
                    if w == 99 {
                        ANIM_OFFSET.fetch_add(1, Ordering::SeqCst);
                        let bar = GetDlgItem(hwnd, IDC_PROGRESS);
                        if !bar.is_null() {
                            InvalidateRect(bar, std::ptr::null(), 0);
                        }
                    }
                    0
                }
                0x002B => {
                    // WM_DRAWITEM
                    let item = &*(l as *const DrawItemStruct);
                    if item.ctl_id as i32 == IDC_PROGRESS {
                        draw_win7_progress(item);
                    } else if (IDC_CHK_STUDIO..=IDC_CHK_PHYSX).contains(&(item.ctl_id as i32)) {
                        draw_aero_checkbox(item);
                    } else if item.ctl_type == 4 {
                        // ODT_BUTTON
                        draw_aero_button(item);
                    }
                    1
                }
                0x0138 => {
                    // WM_CTLCOLORSTATIC
                    let id = GetDlgCtrlID(l as Hwnd);
                    SetBkMode(w as *mut c_void, 1); // TRANSPARENT
                    let color = match id {
                        IDC_TITLE | IDC_SUB => rgb(0xFF, 0xFF, 0xFF),
                        IDC_STATUS => {
                            let st = STATE.lock().unwrap();
                            if st.update {
                                rgb(0xD4, 0x6A, 0x00)
                            } else if st.latest.is_empty() {
                                rgb(0x1E, 0x39, 0x5B)
                            } else {
                                rgb(0x3D, 0x7A, 0x1A)
                            }
                        }
                        IDC_GPU => rgb(0x1E, 0x39, 0x5B),
                        _ => rgb(0x33, 0x33, 0x33),
                    };
                    SetTextColor(w as *mut c_void, color);
                    if id == IDC_TITLE || id == IDC_SUB {
                        cached_brush(&BRUSH_BANNER, rgb(0x3D, 0x6E, 0xA8))
                    } else {
                        cached_brush(&BRUSH_WHITE, rgb(0xFF, 0xFF, 0xFF))
                    }
                }
                0x0135 => {
                    // WM_CTLCOLORBTN (checkboxes, group box)
                    SetBkMode(w as *mut c_void, 1);
                    SetTextColor(w as *mut c_void, rgb(0x1E, 0x39, 0x5B));
                    cached_brush(&BRUSH_WHITE, rgb(0xFF, 0xFF, 0xFF))
                }
                WM_COMMAND => {
                    match w & 0xffff {
                        x if x == IDC_BTN_CHECK as usize => {
                            gui_log_append(hwnd, tr("チェック中...", "Checking..."));
                            let tray = TRAY_HWND.load(Ordering::SeqCst) as Hwnd;
                            start_check(tray, true, is_checked(hwnd, IDC_CHK_STUDIO));
                            refresh_gui();
                        }
                        x if x == IDC_BTN_UPDATE as usize => gui_update(hwnd),
                        x if x == IDC_BTN_DETAILS as usize => {
                            let url = STATE.lock().unwrap().details_url.clone();
                            if !url.is_empty() {
                                let mut cmd = Command::new("cmd.exe");
                                cmd.args(["/c", "start", "", &url])
                                    .creation_flags(0x0800_0000);
                                let _ = cmd.spawn();
                            }
                        }
                        x if (IDC_CHK_STUDIO as usize..=IDC_CHK_PHYSX as usize).contains(&x) => {
                            let state = checkbox_state(x as i32);
                            state.store(!state.load(Ordering::SeqCst), Ordering::SeqCst);
                            let ctrl = GetDlgItem(hwnd, x as i32);
                            if !ctrl.is_null() {
                                InvalidateRect(ctrl, std::ptr::null(), 0);
                            }
                            if x == IDC_CHK_STUDIO as usize {
                                let tray = TRAY_HWND.load(Ordering::SeqCst) as Hwnd;
                                start_check(tray, true, is_checked(hwnd, IDC_CHK_STUDIO));
                                refresh_gui();
                            }
                        }
                        _ => {}
                    }
                    0
                }
                WM_GUI_LOG => {
                    let line = Box::from_raw(l as *mut String);
                    gui_log_append(hwnd, &line);
                    0
                }
                WM_GUI_PROGRESS => {
                    set_gui_progress(w as u32);
                    0
                }
                WM_GUI_DONE => {
                    GUI_BUSY.store(false, Ordering::SeqCst);
                    if w == 0 || w == 1 {
                        set_gui_progress(100);
                    }
                    match w {
                        0 => gui_log_append(hwnd, tr("完了。NVIDIA Appは入れていない。", "Done. The NVIDIA App was not installed.")),
                        1 => gui_log_append(hwnd, tr("完了。再起動が必要。", "Done. A reboot is required.")),
                        _ => gui_log_append(hwnd, tr("インストール失敗。ログは %TEMP%\\nvup-logs\\", "Install failed. Logs: %TEMP%\\nvup-logs\\")),
                    }
                    refresh_gui();
                    let tray = TRAY_HWND.load(Ordering::SeqCst) as Hwnd;
                    if !tray.is_null() {
                        let studio = STATE.lock().unwrap().studio;
                        start_check(tray, false, studio);
                    }
                    0
                }
                0x0133 => {
                    // WM_CTLCOLOREDIT
                    SetBkMode(w as *mut c_void, 1);
                    SetTextColor(w as *mut c_void, rgb(0x33, 0x33, 0x33));
                    GetStockObject(0) as isize // WHITE_BRUSH
                }
                WM_CLOSE => {
                    ShowWindow(hwnd, 0); // SW_HIDE: stay resident in tray
                    trim_working_set();
                    0
                }
                WM_DESTROY => {
                    GUI_HWND.store(0, Ordering::SeqCst);
                    0
                }
                _ => DefWindowProcW(hwnd, msg, w, l),
            }
        }
    }

    pub fn close_existing() {
        unsafe {
            let hwnd = FindWindowW(wide(CLASS_NAME).as_ptr(), std::ptr::null());
            if !hwnd.is_null() {
                PostMessageW(hwnd, WM_CLOSE, 0, 0);
                for _ in 0..20 {
                    if !is_running() {
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                // Frozen instance (e.g. deadlocked old version): force-kill
                // our own exe so the file can be replaced.
                let _ = run_capture(
                    Path::new("taskkill.exe"),
                    &["/IM", "nvup.exe", "/F"],
                );
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
    }

    pub fn is_running() -> bool {
        unsafe {
            !FindWindowW(wide(CLASS_NAME).as_ptr(), std::ptr::null()).is_null()
        }
    }

    pub fn run(show_window: bool, progress_demo: Option<u32>) -> i32 {
        unsafe {
            // Single instance.
            let mutex_name = wide("Local\\nvup-tray");
            let _mutex = CreateMutexW(std::ptr::null_mut(), 0, mutex_name.as_ptr());
            if GetLastError() == 183 {
                // ERROR_ALREADY_EXISTS: ask the running instance to show/check.
                let hwnd = FindWindowW(wide(CLASS_NAME).as_ptr(), std::ptr::null());
                if !hwnd.is_null() {
                    PostMessageW(
                        hwnd,
                        if show_window { WM_REQUEST_SHOW } else { WM_REQUEST_CHECK },
                        0,
                        0,
                    );
                    if let Some(pct) = progress_demo {
                        std::thread::sleep(std::time::Duration::from_millis(400));
                        let gui = FindWindowW(wide(GUI_CLASS).as_ptr(), std::ptr::null());
                        if !gui.is_null() {
                            PostMessageW(gui, WM_GUI_PROGRESS, pct as usize, 0);
                        }
                    }
                }
                return 0;
            }
            FreeConsole();
            // PER_MONITOR_AWARE_V2
            SetProcessDpiAwarenessContext(-4isize as *mut c_void);
            let instance = GetModuleHandleW(std::ptr::null());
            let class_name = wide(CLASS_NAME);
            let cls = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: Some(wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: instance,
                h_icon: std::ptr::null_mut(),
                h_cursor: LoadCursorW(std::ptr::null_mut(), 32512usize as *const u16),
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: std::ptr::null_mut(),
            };
            if RegisterClassExW(&cls) == 0 {
                return 1;
            }
            TASKBAR_CREATED.store(
                RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()),
                Ordering::SeqCst,
            );
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("nvup").as_ptr(),
                0x8000_0000, // WS_POPUP, never shown
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null_mut(),
            );
            if hwnd.is_null() {
                return 1;
            }
            TRAY_HWND.store(hwnd as usize, Ordering::SeqCst);
            TRAY_ICON.store(make_icon() as usize, Ordering::SeqCst);
            add_icon(hwnd);
            SetTimer(hwnd, 1, 6 * 60 * 60 * 1000, None); // check every 6 hours
            if let Some(pct) = progress_demo {
                GUI_PROGRESS.store(pct.min(100), Ordering::SeqCst);
            }
            if show_window {
                show_gui();
                start_check(hwnd, false, false);
            } else {
                SetTimer(hwnd, 2, 10_000, None); // first check 10s after start
            }
            let mut msg: Msg = std::mem::zeroed();
            loop {
                let r = GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0);
                if r <= 0 {
                    break;
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            0
        }
    }
}

fn run_tray(show_window: bool, progress_demo: Option<u32>) -> Result<i32, String> {
    #[cfg(windows)]
    {
        Ok(tray::run(show_window, progress_demo))
    }
    #[cfg(not(windows))]
    {
        Err(tr("トレイ常駐はWindowsでのみ可能", "Tray resident is Windows-only").into())
    }
}

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";

/// Install tray residency: copy to Programs, register a logon scheduled
/// task that launches the tray via conhost --headless (no console flash,
/// and the process is not tied to the installing session), drop the old
/// notify task and Run-key entry, then start the tray now.
fn install_tray() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        tray::close_existing();
        let dest = copy_self_to_programs()?;
        let conhost = PathBuf::from(
            env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()),
        )
        .join("System32")
        .join("conhost.exe");
        let (program, argument) = if conhost.exists() {
            (
                conhost.display().to_string(),
                format!("--headless \"{}\" --tray", dest.display()),
            )
        } else {
            (dest.display().to_string(), "--tray".to_string())
        };
        let script = format!(
            "$ErrorActionPreference='Stop';              $action = New-ScheduledTaskAction -Execute '{}' -Argument '{}';              $trigger = New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME;              try {{ $trigger.Delay = 'PT30S' }} catch {{ }};              $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 0) -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1) -MultipleInstances IgnoreNew;              Register-ScheduledTask -TaskName 'nvup tray' -Action $action -Trigger $trigger -Settings $settings -Description 'nvup tray resident: NVIDIA driver update check every 6 hours.' -Force | Out-Null;              $ws = New-Object -ComObject WScript.Shell; $lnk = $ws.CreateShortcut(\"$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs\\nvup.lnk\"); $lnk.TargetPath = '{}'; $lnk.Arguments = '--gui'; $lnk.WorkingDirectory = '{}'; $lnk.IconLocation = '{},0'; $lnk.Description = 'NVIDIA driver updater'; $lnk.Save(); Start-ScheduledTask -TaskName 'nvup tray'",
            ps_quote(&program),
            ps_quote(&argument),
            ps_quote(&dest.display().to_string()),
            ps_quote(&dest.parent().unwrap().display().to_string()),
            ps_quote(&dest.display().to_string())
        );
        let (ok, out) = run_capture(
            Path::new("powershell.exe"),
            &["-NoProfile", "-Command", &script],
        )
        .map_err(|e| trf("常駐タスク登録を実行できない: {}", "Cannot register tray task: {}", &[e.to_string()]))?;
        if !ok {
            return Err(trf("常駐タスク登録に失敗: {}", "Tray task registration failed: {}", &[out.trim().to_string()]));
        }
        let _ = remove_task(); // notify task superseded by tray
        let _ = run_capture(
            Path::new("reg.exe"),
            &["delete", RUN_KEY, "/v", "nvup", "/f"],
        );
        std::thread::sleep(std::time::Duration::from_millis(2000));
        if !tray::is_running() {
            // Fall back to a detached direct launch.
            let mut c = Command::new(&dest);
            c.arg("--tray")
                .creation_flags(0x0800_0000 | 0x0000_0008); // NO_WINDOW | DETACHED
            let _ = c.spawn();
            std::thread::sleep(std::time::Duration::from_millis(1500));
        }
        Ok(dest)
    }
    #[cfg(not(windows))]
    {
        Err(tr("トレイ常駐はWindowsでのみ可能", "Tray resident is Windows-only").into())
    }
}

fn remove_tray() -> Result<(), String> {
    #[cfg(windows)]
    {
        let _ = run_capture(
            Path::new("reg.exe"),
            &["delete", RUN_KEY, "/v", "nvup", "/f"],
        );
        let _ = run_capture(
            Path::new("powershell.exe"),
            &[
                "-NoProfile",
                "-Command",
                "Unregister-ScheduledTask -TaskName 'nvup tray' -Confirm:$false -ErrorAction SilentlyContinue; Remove-Item \"$env:APPDATA\\Microsoft\\Windows\\Start Menu\\Programs\\nvup.lnk\" -Force -ErrorAction SilentlyContinue",
            ],
        );
        tray::close_existing();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(tr("トレイ常駐はWindowsでのみ可能", "Tray resident is Windows-only").into())
    }
}

// ---------------------------------------------------------------------------
// Main flow
// ---------------------------------------------------------------------------

fn confirm(prompt: &str) -> bool {
    print!("{prompt} [y/N] ");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().lock().read_line(&mut line).is_err() {
        return false;
    }
    matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn real_main() -> i32 {
    let raw: Vec<String> = env::args().skip(1).collect();
    init_lang(&raw);

    // Hidden elevated install step: nvup __install <installer> <clean 0/1> [extra...]
    if raw.first().map(|s| s.as_str()) == Some("__install") {
        let Some(installer) = raw.get(1) else { return 1 };
        let clean = raw.get(2).map(|s| s == "1").unwrap_or(false);
        let extra: Vec<String> = raw.iter().skip(3).cloned().collect();
        return install_package(Path::new(installer), clean, &extra);
    }

    let opts = match parse_args(&raw) {
        Ok(Some(o)) => o,
        Ok(None) => return 0,
        Err(e) => {
            eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
            return 1;
        }
    };

    if opts.tray || opts.gui {
        return match run_tray(opts.gui, opts.progress_demo) {
            Ok(code) => code,
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                1
            }
        };
    }
    if opts.install_tray {
        return match install_tray() {
            Ok(dest) => {
                println!("{}", tr("タスクトレイ常駐を登録して開始した", "Tray resident registered and started"));
                println!("  {}: {}", tr("実行ファイル", "Executable"), dest.display());
                println!("{}", tr("  自動起動: ログオン時タスク「nvup tray」(conhost --headless 経由、コンソールは出ない)", "  Autostart: logon task \"nvup tray\" (via conhost --headless, no console)"));
                println!("{}", tr("  チェック: 起動10秒後と、以後6時間ごと", "  Checks: 10s after start, then every 6 hours"));
                println!("{}", tr("  スタートメニューに「nvup」ショートカットを作成 (GUIが開く)", "  Start Menu shortcut \"nvup\" created (opens the GUI)"));
                println!("{}", tr("  トレイ左クリックでGUI、右クリックでメニュー", "  Left-click the tray icon for the GUI, right-click for the menu"));
                println!("{}", tr("  旧スケジュールタスクは削除済み", "  Old scheduled task removed"));
                0
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                1
            }
        };
    }
    if opts.remove_tray {
        return match remove_tray() {
            Ok(()) => {
                println!("{}", tr("トレイ常駐と自動起動を解除した", "Tray resident and autostart removed"));
                0
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                1
            }
        };
    }
    if opts.test_notification {
        return match show_toast(
            tr("nvup テスト通知", "nvup test notification"),
            tr("新しいNVIDIAドライバーが出たら、こんな感じで知らせる。", "This is how nvup will tell you about a new NVIDIA driver."),
        ) {
            Ok(()) => {
                println!("{}", tr("テスト通知を出した", "Test notification sent"));
                0
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                1
            }
        };
    }
    if opts.install_task {
        return match install_task() {
            Ok(dest) => {
                println!("{}", trf("登録した: タスク「{}」", "Registered task \"{}\"", &[TASK_NAME.to_string()]));
                println!("  {}: {}", tr("実行ファイル", "Executable"), dest.display());
                println!("{}", tr("  タイミング: 毎日12:00 と ログオン2分後", "  Schedule: daily 12:00 and 2 minutes after logon"));
                println!("{}", tr("  新しいドライバーが出たらトースト通知する (同じ版は1回だけ)", "  Toasts when a new driver appears (once per version)"));
                0
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                1
            }
        };
    }
    if opts.remove_task {
        return match remove_task() {
            Ok(()) => {
                println!("{}", trf("タスク「{}」を削除した", "Deleted task \"{}\"", &[TASK_NAME.to_string()]));
                0
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                1
            }
        };
    }

    // 1. Detect GPU + current version (or overrides).
    let gpu = match (&opts.gpu_override, &opts.current_override) {
        (Some(name), Some(ver)) => GpuInfo {
            name: name.clone(),
            driver_version: ver.clone(),
        },
        _ => match detect_gpu() {
            Ok(mut g) => {
                if let Some(name) = &opts.gpu_override {
                    g.name = name.clone();
                }
                if let Some(ver) = &opts.current_override {
                    g.driver_version = ver.clone();
                }
                g
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                return 1;
            }
        },
    };

    // 2. Resolve catalogue ids and fetch the latest release.
    let (psid, pfid) = match resolve_gpu_ids(&gpu.name) {
        Ok(ids) => ids,
        Err(e) => {
            eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
            return 1;
        }
    };
    let latest = match latest_driver(psid, pfid, opts.studio) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
            return 1;
        }
    };

    let kind = if opts.studio { "Studio" } else { "Game Ready" };
    let cmp = version_cmp(&latest.version, &gpu.driver_version);
    let update_available = cmp == std::cmp::Ordering::Greater;

    if opts.json {
        println!(
            "{{\"gpu\":\"{}\",\"current\":\"{}\",\"latest\":\"{}\",\"kind\":\"{}\",\
             \"release_date\":\"{}\",\"update_available\":{},\"download_url\":\"{}\",\
             \"details_url\":\"{}\"}}",
            json_escape(&gpu.name),
            json_escape(&gpu.driver_version),
            json_escape(&latest.version),
            kind,
            json_escape(&latest.release_date),
            update_available,
            json_escape(&latest.download_url),
            json_escape(&latest.details_url),
        );
    } else {
        println!("GPU        : {}", gpu.name);
        println!("{}: {}", tr("現在の版   ", "Current    "), gpu.driver_version);
        println!(
            "{}",
            trf(
                "最新 ({}): {} ({} 公開, {})",
                "Latest ({}): {} (released {}, {})",
                &[
                    kind.to_string(),
                    latest.version.clone(),
                    percent_decode(&latest.release_date),
                    latest.file_size.clone(),
                ],
            )
        );
        if update_available {
            println!("{}", tr("→ アップデートがある", "-> Update available"));
        } else if cmp == std::cmp::Ordering::Equal {
            println!("{}", tr("→ すでに最新", "-> Already up to date"));
        } else {
            println!("{}", tr("→ 現在の方が新しい (ベータ版など)", "-> Installed version is newer (e.g. beta)"));
        }
    }

    if opts.check_only {
        return if update_available { 2 } else { 0 };
    }
    if opts.notify {
        if !update_available {
            return 0;
        }
        let last = fs::read_to_string(last_notified_path()).ok();
        if !should_notify(last.as_deref(), &latest.version) {
            println!("{}", trf("{} は通知済み", "{} already notified", &[latest.version.clone()]));
            return 2;
        }
        let title = trf("NVIDIAドライバー {} が出てる", "NVIDIA driver {} is available", &[latest.version.clone()]);
        let body = trf(
            "{}: {} → {}。更新するには nvup を実行。",
            "{}: {} -> {}. Run nvup to update.",
            &[gpu.name.clone(), gpu.driver_version.clone(), latest.version.clone()],
        );
        match show_toast(&title, &body) {
            Ok(()) => {
                let _ = fs::write(last_notified_path(), &latest.version);
                println!("{}", trf("通知した: {}", "Notified: {}", &[title.clone()]));
            }
            Err(e) => {
                eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
                return 1;
            }
        }
        return 2;
    }
    if !update_available && !opts.force {
        return 0;
    }
    if !opts.yes && !opts.download_only {
        if !confirm(&trf(
            "{} {} をダウンロードしてドライバーだけインストールする?",
            "Download {} {} and install only the driver?",
            &[kind.to_string(), latest.version.clone()],
        )) {
            println!("{}", tr("中止した", "Cancelled"));
            return 0;
        }
    }

    // 3. Download from NVIDIA and verify the signature.
    let installer = match download(&latest.download_url) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
            return 1;
        }
    };
    match verify_signature(&installer) {
        Ok(subject) => println!("{}", trf("署名検証OK: {}", "Signature OK: {}", &[subject.clone()])),
        Err(e) => {
            eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
            let _ = fs::remove_file(&installer);
            return 1;
        }
    }
    if opts.download_only {
        println!("{}", trf("ダウンロードのみ完了: {}", "Download complete: {}", &[installer.display().to_string()]));
        return 0;
    }

    // 4. Install only the display driver component.
    let mut extra: Vec<String> = Vec::new();
    if opts.with_hdaudio {
        extra.push("hdaudio".into());
    }
    if opts.with_physx {
        extra.push("physx".into());
    }
    let code = match install_elevated(&installer, opts.clean, &extra) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{}", trf("エラー: {}", "Error: {}", &[e.clone()]));
            return 1;
        }
    };
    if !opts.keep_installer && (code == 0 || code == 1) {
        let _ = fs::remove_file(&installer);
    }

    match code {
        0 | 1 => {
            // Verify what nvidia-smi reports now.
            if let Ok(g) = detect_gpu() {
                println!("{}", trf("インストール後の版: {}", "Version after install: {}", &[g.driver_version.clone()]));
                if version_cmp(&g.driver_version, &latest.version) != std::cmp::Ordering::Equal
                    && code == 0
                {
                    println!("{}", tr("(再起動後に反映される場合がある)", "(may take effect after a reboot)"));
                }
            }
            if code == 1 {
                println!("{}", tr("完了。再起動が必要。", "Done. A reboot is required."));
                3
            } else {
                println!("{}", tr("完了。NVIDIA Appは入れていない。", "Done. The NVIDIA App was not installed."));
                0
            }
        }
        other => {
            eprintln!("{}", trf("インストール失敗 (終了コード {})。インストーラーは残してある: {}", "Install failed (exit code {}). Installer kept at: {}", &[other.to_string(), installer.display().to_string()]));
            1
        }
    }
}

fn main() -> ExitCode {
    ExitCode::from(real_main() as u8)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_compare() {
        assert_eq!(version_cmp("621.47", "621.01"), std::cmp::Ordering::Greater);
        assert_eq!(version_cmp("621.47", "621.47"), std::cmp::Ordering::Equal);
        assert_eq!(version_cmp("566.36", "621.47"), std::cmp::Ordering::Less);
    }

    #[test]
    fn wmi_version_convert() {
        assert_eq!(wmi_to_nvidia_version("32.0.16.2147").unwrap(), "621.47");
        assert_eq!(wmi_to_nvidia_version("31.0.15.3623").unwrap(), "536.23");
        assert!(wmi_to_nvidia_version("garbage").is_none());
    }

    #[test]
    fn gpu_name_normalize_and_match() {
        assert_eq!(
            normalize_gpu_name("NVIDIA GeForce RTX 3060 Ti"),
            normalize_gpu_name("GeForce RTX 3060 Ti")
        );
        assert_eq!(guess_series_id("NVIDIA GeForce RTX 3060 Ti"), Some(120));
        assert_eq!(guess_series_id("NVIDIA GeForce RTX 4070 Laptop GPU"), Some(129));
        assert_eq!(guess_series_id("NVIDIA GeForce GTX 1660 SUPER"), Some(112));
    }

    #[test]
    fn lookup_xml_parse() {
        let xml = "<LookupValues>\
            <LookupValue><Name>GeForce RTX 3060 Ti</Name><Value>934</Value></LookupValue>\
            <LookupValue><Name>GeForce RTX 3060</Name><Value>942</Value></LookupValue>\
            </LookupValues>";
        let items = parse_lookup_xml(xml);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], ("GeForce RTX 3060 Ti".to_string(), 934));
    }

    #[test]
    fn ajax_parse() {
        // Trimmed shape of the real AjaxDriverService response (2026-12-18).
        let body = r#"{ "Success" : "2", "IDS" : [
          { "downloadInfo": { "Version" : "621.47", "IsBeta" : "0", "IsCRD" : "0",
            "ReleaseDateTime" : "2026-12-1",
            "DownloadURL" : "https://jp.download.nvidia.com/Windows/621.47/621.47-desktop-win10-win11-64bit-international-dch-whql.exe",
            "DownloadURLFileSize" : "1.04 GB",
            "DetailsURL" : "https://www.nvidia.com/ja-jp/drivers/details/288988/" } },
          { "downloadInfo": { "Version" : "621.47", "IsBeta" : "0", "IsCRD" : "1",
            "ReleaseDateTime" : "2026-12-1",
            "DownloadURL" : "https://jp.download.nvidia.com/Windows/621.47/621.47-desktop-win10-win11-64bit-international-nsd-dch-whql.exe",
            "DownloadURLFileSize" : "1.04 GB",
            "DetailsURL" : "https://www.nvidia.com/ja-jp/drivers/details/288997/" } }
        ] }"#;
        let drivers = parse_ajax_drivers(body);
        assert_eq!(drivers.len(), 2);
        assert!(!drivers[0].is_studio);
        assert!(drivers[1].is_studio);
        assert_eq!(drivers[0].version, "621.47");
    }

    #[test]
    fn notify_once_per_version() {
        assert!(should_notify(None, "622.10"));
        assert!(should_notify(Some("621.47"), "622.10"));
        assert!(!should_notify(Some("622.10"), "622.10"));
        assert!(!should_notify(Some("622.10\n"), "622.10"));
    }

    #[test]
    fn curl_percent_parse() {
        assert_eq!(parse_curl_percent("#### 42.5%"), Some(42));
        assert_eq!(parse_curl_percent("100.0%"), Some(100));
        assert_eq!(parse_curl_percent("no percent"), None);
    }

    #[test]
    fn download_url_validation() {
        assert!(validate_download_url(
            "https://jp.download.nvidia.com/Windows/621.47/x.exe"
        )
        .is_ok());
        assert!(validate_download_url("https://evil.example.com/x.exe").is_err());
        assert!(validate_download_url("http://jp.download.nvidia.com/x.exe").is_err());
        assert!(validate_download_url("https://nvidia.com.evil.com/x.exe").is_err());
    }
}
