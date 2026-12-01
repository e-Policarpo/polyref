//! Bridge to Apple Pages (macOS).
//!
//! **Document pass.** While writing, type placeholders in the body text:
//! `{@ando2013}`, several at once `{@ando2013; @abbott2016}`, and `{@bibliography}`
//! where the reference list should go. [`format_document`] makes a copy of the
//! document (`Name (formatted).pages`), replaces every placeholder with a citation in
//! the chosen CSL style and inserts the formatted reference list. The original keeps
//! its placeholders, so you can re-run with another style at any time.
//!
//! **Quick insert.** [`install_quick_action`] adds a Services-menu item to Pages that
//! opens Polyref's picker and types the chosen placeholder/citation at the cursor.
//!
//! Pages is driven through AppleScript (`osascript`). Its scripting can set fonts but
//! not superscript, so superscript citations use Unicode superscript digits.
//! Placeholders in footnotes, text boxes and tables are not reached (body text only).

use crate::cite::{self, Rich};
use crate::library::Library;
use anyhow::{Context, Result, anyhow, bail};
use regex::Regex;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime};
use unicode_segmentation::UnicodeSegmentation;

static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{@([^{}\r\n]+)\}").unwrap());
pub const BIBLIOGRAPHY: &str = "bibliography";
const PAGES_ID: &str = "com.apple.Pages";

#[derive(Debug, Clone, PartialEq)]
pub struct Placeholder {
    /// 1-based character index as Pages counts them (grapheme clusters).
    pub start: usize,
    /// Length in characters.
    pub len: usize,
    pub raw: String,
    pub keys: Vec<String>,
    /// Whitespace (space or no-break space) right before the placeholder.
    pub after_space: bool,
}

#[derive(Debug, Default)]
pub struct Scan {
    pub cites: Vec<Placeholder>,
    pub bibliography: Option<Placeholder>,
}

/// Parse "{@a; @b, c}" contents into keys.
pub fn parse_keys(inner: &str) -> Vec<String> {
    inner
        .split([';', ',', ' ', '\u{a0}'])
        .map(|k| k.trim().trim_start_matches('@').trim())
        .filter(|k| !k.is_empty())
        .map(str::to_string)
        .collect()
}

pub fn scan(text: &str) -> Scan {
    // byte offset → 1-based grapheme index
    let starts: Vec<usize> = text.grapheme_indices(true).map(|(i, _)| i).collect();
    let index_of = |byte: usize| starts.partition_point(|&s| s < byte) + 1;
    let mut out = Scan::default();
    for m in PLACEHOLDER.captures_iter(text) {
        let whole = m.get(0).unwrap();
        let keys = parse_keys(&m[1]);
        let ph = Placeholder {
            start: index_of(whole.start()),
            len: whole.as_str().graphemes(true).count(),
            raw: whole.as_str().to_string(),
            after_space: text[..whole.start()].ends_with([' ', '\u{a0}']),
            keys,
        };
        if ph.keys.len() == 1 && ph.keys[0].eq_ignore_ascii_case(BIBLIOGRAPHY) {
            out.bibliography.get_or_insert(ph);
        } else {
            out.cites.push(ph);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// AppleScript plumbing

pub fn osascript(script: &str) -> Result<String> {
    let mut child = Command::new("/usr/bin/osascript")
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("running osascript")?;
    child.stdin.take().unwrap().write_all(script.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if err.contains("-1743") || err.contains("Not authorized") || err.contains("não autorizad") {
            bail!("macOS blocked Polyref from controlling Pages. Allow it in System Settings → Privacy & Security → Automation, then try again. ({err})");
        }
        bail!("AppleScript failed: {err}");
    }
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if s.ends_with('\n') {
        s.pop();
    }
    Ok(s)
}

/// AppleScript string literal (handles quotes, backslashes, returns, tabs).
fn as_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\r' | '\n' => out.push_str("\" & return & \""),
            '\t' => out.push_str("\" & tab & \""),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

fn posix(p: &Path) -> String {
    as_str(&p.display().to_string())
}

fn copy_recursively(src: &Path, dst: &Path) -> Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_recursively(&e.path(), &dst.join(e.file_name()))?;
        }
    } else {
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Document pass

#[derive(Debug, Clone)]
pub struct Options {
    pub style_id: String,
    /// Where to write; default "<name> (formatted).pages" next to the source.
    pub output: Option<PathBuf>,
    /// Unattended run (re-format on save): format whatever is saved on disk even if
    /// the original has newer unsaved edits, give the window focus back right after
    /// opening the copy, and close the copy when done.
    pub background: bool,
}

#[derive(Debug)]
pub struct Report {
    pub output: PathBuf,
    pub citations: usize,
    pub references: usize,
    pub missing: Vec<String>,
    pub bibliography_placed: bool,
}

pub fn default_output(src: &Path) -> PathBuf {
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    src.with_file_name(format!("{stem} (formatted).pages"))
}

/// One edit: replace characters start..start+len-1 (after verifying they still read
/// `expect`) by `runs`.
struct Edit {
    start: usize,
    len: usize,
    expect: String,
    runs: Rich,
}

pub fn format_document(lib: &Library, src: &Path, opts: &Options) -> Result<Report> {
    let src = src.canonicalize().with_context(|| format!("{}", src.display()))?;
    if !src.extension().is_some_and(|e| e.eq_ignore_ascii_case("pages")) {
        bail!("{} is not a Pages document", src.display());
    }
    let dest = opts.output.clone().unwrap_or_else(|| default_output(&src));
    if dest == src {
        bail!("output would overwrite the original document");
    }
    let style = cite::load_style(&opts.style_id)?;

    // Refuse if the original has unsaved edits (we copy the file on disk), and
    // close an earlier formatted copy so it can be replaced.
    let state = osascript(&format!(
        r#"tell application id "{PAGES_ID}"
    set r to "ok"
    repeat with d in documents
        try
            set p to POSIX path of (file of d as alias)
            if p is {src} and modified of d then set r to "modified"
            if p is {dest} or p is ({dest} & "/") then close d saving no
        end try
    end repeat
    return r
end tell"#,
        src = posix(&src),
        dest = posix(&dest),
    ))?;
    if state == "modified" && !opts.background {
        bail!("{} has unsaved changes in Pages; save it first", src.display());
    }

    if dest.exists() {
        if dest.is_dir() { std::fs::remove_dir_all(&dest)? } else { std::fs::remove_file(&dest)? }
    }
    copy_recursively(&src, &dest).with_context(|| format!("copying to {}", dest.display()))?;

    // Open the copy and read its body text.
    // In background mode, note the window the user is in and raise it again as soon
    // as the copy has opened, so typing keeps going to their document.
    let (remember, restore) = if opts.background {
        (
            "set prevWin to missing value\n    try\n        set prevWin to id of front window\n    end try\n",
            "\n    if prevWin is not missing value then\n        try\n            set index of window id prevWin to 1\n        end try\n    end if",
        )
    } else {
        ("", "")
    };
    let opened = osascript(&format!(
        r#"tell application id "{PAGES_ID}"
    {remember}set d to open (POSIX file {dest}){restore}
    delay 0.5
    if not (document body of d) then error "This is a page-layout document; only word-processing documents have body text."
    return (id of d) & linefeed & (body text of d)
end tell"#,
        dest = posix(&dest),
    ))?;
    let (doc_id, text) = opened.split_once('\n').ok_or_else(|| anyhow!("unexpected reply from Pages"))?;
    let found = scan(text);

    // Format.
    let groups: Vec<Vec<String>> = found.cites.iter().map(|p| p.keys.clone()).collect();
    let out = cite::format(lib, &style, &groups)?;
    let superscript_style = out.citations.iter().flatten().any(|r| r.superscript);

    let mut edits: Vec<Edit> = Vec::new();
    for (ph, runs) in found.cites.iter().zip(&out.citations) {
        if runs.is_empty() {
            continue; // all keys unknown: leave the placeholder visible
        }
        let mut runs = cite::unicode_superscripts(runs);
        let (mut start, mut len, mut expect) = (ph.start, ph.len, ph.raw.clone());
        if ph.after_space {
            // "text {@k}" → "text [1]": the style's own leading space is redundant,
            // and superscripts attach to the word: "text¹".
            if let Some(first) = runs.first_mut() {
                first.text = first.text.trim_start_matches([' ', '\u{a0}']).to_string();
            }
            if superscript_style && start > 1 {
                let prev: String = text.graphemes(true).nth(start - 2).unwrap_or(" ").to_string();
                start -= 1;
                len += 1;
                expect = format!("{prev}{expect}");
            }
        }
        edits.push(Edit { start, len, expect, runs });
    }
    if let Some(ph) = &found.bibliography {
        let mut runs = Rich::new();
        for (i, (_, r)) in out.bibliography.iter().enumerate() {
            if i > 0 {
                runs.push(cite::Run { text: "\r".into(), ..Default::default() });
            }
            runs.extend(cite::unicode_superscripts(r));
        }
        if runs.is_empty() {
            runs.push(cite::Run { text: "(no references cited)".into(), ..Default::default() });
        }
        edits.push(Edit { start: ph.start, len: ph.len, expect: ph.raw.clone(), runs });
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.start)); // back to front keeps indices valid

    osascript(&edit_script(doc_id, &edits, opts.background))?;

    Ok(Report {
        output: dest,
        citations: edits.len() - usize::from(found.bibliography.is_some()),
        references: out.bibliography.len(),
        missing: out.missing,
        bibliography_placed: found.bibliography.is_some(),
    })
}

fn edit_script(doc_id: &str, edits: &[Edit], close: bool) -> String {
    let mut s = String::from(
        r#"use framework "AppKit"
use scripting additions

on variantOf(fname, wantItalic, wantBold)
    set fm to current application's NSFontManager's sharedFontManager()
    set f to current application's NSFont's fontWithName:fname |size|:12
    if f is missing value then return fname
    if wantItalic then set f to (fm's convertFont:f toHaveTrait:(current application's NSItalicFontMask))
    if wantBold then set f to (fm's convertFont:f toHaveTrait:(current application's NSBoldFontMask))
    return (f's fontName()) as text
end variantOf

"#,
    );
    s.push_str(&format!("tell application id \"{PAGES_ID}\"\n    set d to document id {}\n", as_str(doc_id)));
    s.push_str("    tell body text of d\n");
    for e in edits {
        let end = e.start + e.len - 1;
        let text = cite::plain(&e.runs);
        s.push_str(&format!(
            "        considering case\n            if ((characters {st} thru {end}) as text) is not {exp} then error \"Polyref: the document changed while formatting (expected \" & {exp} & \" at character {st}). Nothing was saved.\"\n        end considering\n",
            st = e.start,
            exp = as_str(&e.expect),
        ));
        s.push_str(&format!("        set baseFont to font of character {}\n", e.start));
        if e.len > 1 {
            s.push_str(&format!("        delete (characters {} thru {})\n", e.start + 1, end));
        }
        s.push_str(&format!("        set character {} to {}\n", e.start, as_str(&text)));
        // fonts for italic/bold runs
        let mut offset = 0usize;
        for r in &e.runs {
            let n = r.text.graphemes(true).count();
            if (r.italic || r.bold) && n > 0 && !r.text.trim().is_empty() {
                let a = e.start + offset;
                s.push_str(&format!(
                    "        set font of (characters {a} thru {b}) to my variantOf(baseFont, {i}, {bo})\n",
                    b = a + n - 1,
                    i = r.italic,
                    bo = r.bold,
                ));
            }
            offset += n;
        }
    }
    s.push_str("    end tell\n    save d\n");
    if close {
        s.push_str("    close d saving no\n");
    }
    s.push_str("end tell\nreturn \"ok\"\n");
    s
}

// ---------------------------------------------------------------------------
// Re-format on save

/// What a save changes on disk: newest modification time and total size of the
/// document (a single file, or every file inside a package directory).
/// `None` while the document is missing (e.g. mid-way through an atomic save).
pub fn fingerprint(path: &Path) -> Option<(SystemTime, u64)> {
    fn walk(p: &Path, acc: &mut (SystemTime, u64)) -> std::io::Result<()> {
        let md = std::fs::symlink_metadata(p)?;
        acc.0 = acc.0.max(md.modified()?);
        if md.is_dir() {
            for e in std::fs::read_dir(p)? {
                walk(&e?.path(), acc)?;
            }
        } else {
            acc.1 += md.len();
        }
        Ok(())
    }
    let mut acc = (SystemTime::UNIX_EPOCH, 0);
    walk(path, &mut acc).ok().map(|()| acc)
}

/// Detects finished saves of a document by polling [`fingerprint`]. A change is
/// reported once the document has stopped changing for [`SaveWatcher::SETTLE`], so a
/// save that writes several files (or Pages' autosave) triggers one run, not many.
pub struct SaveWatcher {
    pub path: PathBuf,
    seen: Option<(SystemTime, u64)>,
    candidate: Option<((SystemTime, u64), Instant)>,
    /// A finished save not yet acted on (waiting for the user to be idle).
    pending: bool,
}

impl SaveWatcher {
    pub const SETTLE: Duration = Duration::from_millis(1500);

    /// Start watching; the document as it is now counts as already handled.
    pub fn new(path: &Path) -> Self {
        Self { path: path.to_path_buf(), seen: fingerprint(path), candidate: None, pending: false }
    }

    /// Call periodically. True when a save has finished and the user is idle
    /// (`idle`, see [`user_is_idle`]); a save made while busy waits for idleness.
    /// Pages autosaves in place while you type, so without the idle gate the copy
    /// would be opened in the middle of typing.
    pub fn due(&mut self, now: Instant, idle: bool) -> bool {
        if self.poll(now) {
            self.pending = true;
        }
        if self.pending && idle {
            self.pending = false;
            return true;
        }
        false
    }

    /// True when a save has finished since the last true (no idle gate).
    pub fn poll(&mut self, now: Instant) -> bool {
        let Some(fp) = fingerprint(&self.path) else {
            self.candidate = None;
            return false;
        };
        if Some(fp) == self.seen {
            self.candidate = None;
            return false;
        }
        match self.candidate {
            Some((c, since)) if c == fp => {
                if now.duration_since(since) >= Self::SETTLE {
                    self.seen = Some(fp);
                    self.candidate = None;
                    return true;
                }
            }
            _ => self.candidate = Some((fp, now)),
        }
        false
    }
}

/// How long to wait after the last keystroke or mouse move before re-formatting.
pub const IDLE_BEFORE_REFORMAT: Duration = Duration::from_secs(3);

/// Time since the last keyboard/mouse input (macOS `HIDIdleTime`).
pub fn user_idle_time() -> Option<Duration> {
    let out = Command::new("/usr/sbin/ioreg").args(["-c", "IOHIDSystem", "-d", "4"]).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("\"HIDIdleTime\""))?;
    let ns: u64 = line.rsplit('=').next()?.trim().parse().ok()?;
    Some(Duration::from_nanos(ns))
}

/// The user has not typed or moved the mouse for [`IDLE_BEFORE_REFORMAT`].
/// If the idle time cannot be read, assume idle rather than never running.
pub fn user_is_idle() -> bool {
    user_idle_time().is_none_or(|d| d >= IDLE_BEFORE_REFORMAT)
}

// ---------------------------------------------------------------------------
// Quick Action (Services menu)

pub const QUICK_ACTION_NAME: &str = "Polyref – Insert Citation";

pub fn quick_action_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_default()
        .join("Library/Services")
        .join(format!("{QUICK_ACTION_NAME}.workflow"))
}

/// Install a Services-menu Quick Action for Pages that runs
/// `<picker> --pick` and inserts its output at the cursor.
pub fn install_quick_action(picker: &Path) -> Result<PathBuf> {
    let wf = quick_action_path();
    let contents = wf.join("Contents");
    std::fs::create_dir_all(&contents)?;
    let command = format!("{} --pick", shell_quote(&picker.display().to_string()));
    std::fs::write(contents.join("Info.plist"), SERVICE_INFO_PLIST.replace("{NAME}", &xml_escape(QUICK_ACTION_NAME)))?;
    std::fs::write(contents.join("document.wflow"), WORKFLOW_PLIST.replace("{COMMAND}", &xml_escape(&command)))?;
    // Ask the services daemon to pick up the new item.
    let _ = Command::new("/System/Library/CoreServices/pbs").arg("-update").status();
    Ok(wf)
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

const SERVICE_INFO_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>NSServices</key>
	<array>
		<dict>
			<key>NSIconName</key>
			<string>NSActionTemplate</string>
			<key>NSMenuItem</key>
			<dict>
				<key>default</key>
				<string>{NAME}</string>
			</dict>
			<key>NSMessage</key>
			<string>runWorkflowAsService</string>
			<key>NSRequiredContext</key>
			<dict>
				<key>NSApplicationIdentifier</key>
				<string>com.apple.Pages</string>
			</dict>
			<key>NSReturnTypes</key>
			<array>
				<string>public.utf8-plain-text</string>
			</array>
		</dict>
	</array>
</dict>
</plist>
"#;

const WORKFLOW_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>AMApplicationBuild</key>
	<string>523</string>
	<key>AMApplicationVersion</key>
	<string>2.10</string>
	<key>AMDocumentVersion</key>
	<string>2</string>
	<key>actions</key>
	<array>
		<dict>
			<key>action</key>
			<dict>
				<key>AMAccepts</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Optional</key>
					<true/>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>AMActionVersion</key>
				<string>2.0.3</string>
				<key>AMApplication</key>
				<array>
					<string>Automator</string>
				</array>
				<key>AMParameterProperties</key>
				<dict>
					<key>COMMAND_STRING</key>
					<dict/>
					<key>CheckedForUserDefaultShell</key>
					<dict/>
					<key>inputMethod</key>
					<dict/>
					<key>shell</key>
					<dict/>
					<key>source</key>
					<dict/>
				</dict>
				<key>AMProvides</key>
				<dict>
					<key>Container</key>
					<string>List</string>
					<key>Types</key>
					<array>
						<string>com.apple.cocoa.string</string>
					</array>
				</dict>
				<key>ActionBundlePath</key>
				<string>/System/Library/Automator/Run Shell Script.action</string>
				<key>ActionName</key>
				<string>Run Shell Script</string>
				<key>ActionParameters</key>
				<dict>
					<key>COMMAND_STRING</key>
					<string>{COMMAND}</string>
					<key>CheckedForUserDefaultShell</key>
					<true/>
					<key>inputMethod</key>
					<integer>0</integer>
					<key>shell</key>
					<string>/bin/zsh</string>
					<key>source</key>
					<string></string>
				</dict>
				<key>BundleIdentifier</key>
				<string>com.apple.RunShellScript</string>
				<key>CFBundleVersion</key>
				<string>2.0.3</string>
				<key>CanShowSelectedItemsWhenRun</key>
				<false/>
				<key>CanShowWhenRun</key>
				<true/>
				<key>Category</key>
				<array>
					<string>AMCategoryUtilities</string>
				</array>
				<key>Class Name</key>
				<string>RunShellScriptAction</string>
				<key>InputUUID</key>
				<string>6E8B5B3A-7C55-4C1E-9D1B-3F1D7A6C0A01</string>
				<key>Keywords</key>
				<array>
					<string>Shell</string>
					<string>Script</string>
					<string>Command</string>
					<string>Run</string>
					<string>Unix</string>
				</array>
				<key>OutputUUID</key>
				<string>6E8B5B3A-7C55-4C1E-9D1B-3F1D7A6C0A02</string>
				<key>UUID</key>
				<string>6E8B5B3A-7C55-4C1E-9D1B-3F1D7A6C0A03</string>
				<key>UnlocalizedApplications</key>
				<array>
					<string>Automator</string>
				</array>
				<key>arguments</key>
				<dict>
					<key>0</key>
					<dict>
						<key>default value</key>
						<integer>0</integer>
						<key>name</key>
						<string>inputMethod</string>
						<key>required</key>
						<string>0</string>
						<key>type</key>
						<string>0</string>
						<key>uuid</key>
						<string>0</string>
					</dict>
					<key>1</key>
					<dict>
						<key>default value</key>
						<false/>
						<key>name</key>
						<string>CheckedForUserDefaultShell</string>
						<key>required</key>
						<string>0</string>
						<key>type</key>
						<string>0</string>
						<key>uuid</key>
						<string>1</string>
					</dict>
					<key>2</key>
					<dict>
						<key>default value</key>
						<string></string>
						<key>name</key>
						<string>source</string>
						<key>required</key>
						<string>0</string>
						<key>type</key>
						<string>0</string>
						<key>uuid</key>
						<string>2</string>
					</dict>
					<key>3</key>
					<dict>
						<key>default value</key>
						<string></string>
						<key>name</key>
						<string>COMMAND_STRING</string>
						<key>required</key>
						<string>0</string>
						<key>type</key>
						<string>0</string>
						<key>uuid</key>
						<string>3</string>
					</dict>
					<key>4</key>
					<dict>
						<key>default value</key>
						<string>/bin/sh</string>
						<key>name</key>
						<string>shell</string>
						<key>required</key>
						<string>0</string>
						<key>type</key>
						<string>0</string>
						<key>uuid</key>
						<string>4</string>
					</dict>
				</dict>
				<key>isViewVisible</key>
				<integer>1</integer>
				<key>location</key>
				<string>309.000000:253.000000</string>
				<key>nibPath</key>
				<string>/System/Library/Automator/Run Shell Script.action/Contents/Resources/Base.lproj/main.nib</string>
			</dict>
			<key>isViewVisible</key>
			<integer>1</integer>
		</dict>
	</array>
	<key>connectors</key>
	<dict/>
	<key>workflowMetaData</key>
	<dict>
		<key>applicationBundleID</key>
		<string>com.apple.Pages</string>
		<key>applicationBundleIDsByPath</key>
		<dict/>
		<key>inputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>outputTypeIdentifier</key>
		<string>com.apple.Automator.text</string>
		<key>presentationMode</key>
		<integer>11</integer>
		<key>processesInput</key>
		<false/>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.Pages</string>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>com.apple.Automator.text</string>
		<key>serviceProcessesInput</key>
		<false/>
		<key>systemImageName</key>
		<string>NSActionTemplate</string>
		<key>useAutomaticInputType</key>
		<false/>
		<key>workflowTypeIdentifier</key>
		<string>com.apple.Automator.servicesMenu</string>
	</dict>
</dict>
</plist>
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanning() {
        let t = "Café 😀 as shown {@ando2013}.\rBoth {@a; @b, c} and{@x}.\r{@bibliography}";
        let s = scan(t);
        assert_eq!(s.cites.len(), 3);
        let p = &s.cites[0];
        assert_eq!((p.start, p.len), (17, 11));
        assert_eq!(p.keys, vec!["ando2013"]);
        assert!(p.after_space);
        assert_eq!(s.cites[1].keys, vec!["a", "b", "c"]);
        assert!(!s.cites[2].after_space);
        let b = s.bibliography.unwrap();
        assert_eq!(&t.graphemes(true).skip(b.start - 1).take(b.len).collect::<String>(), "{@bibliography}");
    }

    #[test]
    fn applescript_literals() {
        assert_eq!(as_str(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(as_str("x\ry"), r#""x" & return & "y""#);
    }

    #[test]
    fn workflow_is_valid_plist() {
        for p in [WORKFLOW_PLIST.replace("{COMMAND}", "x"), SERVICE_INFO_PLIST.replace("{NAME}", "y")] {
            assert!(p.starts_with("<?xml") && p.trim_end().ends_with("</plist>"));
            assert_eq!(p.matches("<dict>").count(), p.matches("</dict>").count());
            assert_eq!(p.matches("<array>").count(), p.matches("</array>").count());
        }
    }

    #[test]
    fn save_watcher_debounces() {
        use std::time::{Duration, Instant, SystemTime};
        let dir = tempfile::tempdir().unwrap();
        let bump = |p: &std::path::Path, secs: u64, body: &str| {
            std::fs::write(p, body).unwrap();
            let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000 + secs);
            std::fs::File::options().write(true).open(p).unwrap().set_modified(t).unwrap();
        };

        // Single-file document.
        let doc = dir.path().join("a.pages");
        bump(&doc, 0, "v0");
        let mut w = SaveWatcher::new(&doc);
        let t0 = Instant::now();
        assert!(!w.poll(t0), "unchanged");
        bump(&doc, 10, "v1");
        assert!(!w.poll(t0), "change seen, not settled yet");
        bump(&doc, 11, "v1+"); // still being written
        assert!(!w.poll(t0 + Duration::from_secs(1)));
        assert!(!w.poll(t0 + Duration::from_secs(2)), "settle restarts after a new change");
        assert!(w.poll(t0 + Duration::from_secs(3)), "settled");
        assert!(!w.poll(t0 + Duration::from_secs(9)), "reported once");

        // Missing document (atomic save in progress) is not a change.
        std::fs::remove_file(&doc).unwrap();
        assert!(!w.poll(t0 + Duration::from_secs(10)));

        // Package document: a file inside changes.
        let pkg = dir.path().join("b.pages");
        std::fs::create_dir_all(pkg.join("Data")).unwrap();
        bump(&pkg.join("Index.zip"), 0, "x");
        let mut w = SaveWatcher::new(&pkg);
        bump(&pkg.join("Data/img.png"), 20, "png");
        assert!(!w.poll(t0));
        assert!(w.poll(t0 + Duration::from_secs(2)));

        // Idle gate: a settled save waits until the user is idle, then fires once.
        bump(&pkg.join("Data/img.png"), 30, "png2");
        assert!(!w.due(t0, false));
        assert!(!w.due(t0 + Duration::from_secs(2), false), "busy typing: held back");
        assert!(!w.due(t0 + Duration::from_secs(5), false));
        assert!(w.due(t0 + Duration::from_secs(6), true), "idle: runs");
        assert!(!w.due(t0 + Duration::from_secs(7), true), "once");
        assert!(super::user_idle_time().is_some(), "HIDIdleTime readable");
    }
}
