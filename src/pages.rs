//! Bridge to Apple Pages (macOS).
//!
//! **Document pass.** While writing, type placeholders in the body text:
//! `{@ando2013}`, several at once `{@ando2013; @abbott2016}`, and `{@bibliography}`
//! where the reference list should go. [`format_document`] makes a copy of the
//! document (`Name (formatted).pages`), replaces every placeholder with a citation in
//! the chosen CSL style and inserts the formatted reference list. The original keeps
//! its placeholders, so you can re-run with another style at any time.
//!
//! **Services menu.** [`install_quick_action`] adds two items to Pages' Services menu:
//! *Insert Citation* opens Polyref's picker and types the chosen placeholder/citation
//! at the cursor; *Format Document* runs [`format_front_document`] on the document
//! you are in.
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
    if state == "modified" {
        bail!("{} has unsaved changes in Pages; save it first", src.display());
    }

    if dest.exists() {
        if dest.is_dir() { std::fs::remove_dir_all(&dest)? } else { std::fs::remove_file(&dest)? }
    }
    copy_recursively(&src, &dest).with_context(|| format!("copying to {}", dest.display()))?;

    // Open the copy and read its body text.
    let opened = osascript(&format!(
        r#"tell application id "{PAGES_ID}"
    set d to open (POSIX file {dest})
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

    osascript(&edit_script(doc_id, &edits))?;

    Ok(Report {
        output: dest,
        citations: edits.len() - usize::from(found.bibliography.is_some()),
        references: out.bibliography.len(),
        missing: out.missing,
        bibliography_placed: found.bibliography.is_some(),
    })
}

fn edit_script(doc_id: &str, edits: &[Edit]) -> String {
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
    s.push_str("    end tell\n    save d\nend tell\nreturn \"ok\"\n");
    s
}

// ---------------------------------------------------------------------------
// Quick Action (Services menu)

pub const QUICK_ACTION_NAME: &str = "Polyref – Insert Citation";
pub const FORMAT_ACTION_NAME: &str = "Polyref – Format Document";

pub fn quick_action_path(name: &str) -> PathBuf {
    dirs::home_dir().unwrap_or_default().join("Library/Services").join(format!("{name}.workflow"))
}

/// Install Pages' Services-menu items: *Insert Citation* runs `<app> --pick` and
/// inserts its output at the cursor; *Format Document* runs `<app> --format-front`.
pub fn install_quick_action(app: &Path) -> Result<Vec<PathBuf>> {
    let exe = shell_quote(&app.display().to_string());
    let paths = vec![
        install_service(QUICK_ACTION_NAME, &format!("{exe} --pick"), true)?,
        install_service(FORMAT_ACTION_NAME, &format!("{exe} --format-front"), false)?,
    ];
    // Ask the services daemon to pick up the new items.
    let _ = Command::new("/System/Library/CoreServices/pbs").arg("-update").status();
    Ok(paths)
}

fn service_plists(name: &str, command: &str, returns_text: bool) -> (String, String) {
    let (returns, output) = if returns_text {
        (SERVICE_RETURNS_TEXT, "com.apple.Automator.text")
    } else {
        ("", "com.apple.Automator.nothing")
    };
    (
        SERVICE_INFO_PLIST.replace("{NAME}", &xml_escape(name)).replace("{RETURNS}", returns),
        WORKFLOW_PLIST.replace("{COMMAND}", &xml_escape(command)).replace("{OUTPUT}", output),
    )
}

fn install_service(name: &str, command: &str, returns_text: bool) -> Result<PathBuf> {
    let wf = quick_action_path(name);
    let contents = wf.join("Contents");
    std::fs::create_dir_all(&contents)?;
    let (info, flow) = service_plists(name, command, returns_text);
    std::fs::write(contents.join("Info.plist"), info)?;
    std::fs::write(contents.join("document.wflow"), flow)?;
    Ok(wf)
}

/// The document the user is working in, for the *Format Document* service: Pages'
/// front document, saved first if it has unsaved edits. If the front document is
/// itself a formatted copy, its original is used instead.
pub fn front_document() -> Result<PathBuf> {
    let p = osascript(&format!(
        r#"tell application id "{PAGES_ID}"
    if (count of documents) is 0 then error "No Pages document is open."
    set d to front document
    set f to file of d
    if f is missing value then error "Save this document once (File → Save) before formatting it."
    if modified of d then save d
    return POSIX path of (f as alias)
end tell"#
    ))?;
    let p = PathBuf::from(p.trim_end_matches('/'));
    Ok(original_of(&p).unwrap_or(p))
}

/// "Thesis (formatted).pages" → "Thesis.pages", when that file exists.
fn original_of(p: &Path) -> Option<PathBuf> {
    let name = p.file_name()?.to_str()?;
    let stem = name.strip_suffix(" (formatted).pages")?;
    let orig = p.with_file_name(format!("{stem}.pages"));
    orig.exists().then_some(orig)
}

/// *Format Document* service: format the document the user is in.
pub fn format_front_document(lib: &Library) -> Result<Report> {
    let doc = front_document()?;
    format_document(lib, &doc, &Options { style_id: lib.style_id(), output: None })
}

/// Show a macOS notification (best effort).
pub fn notify(title: &str, message: &str) {
    let _ = osascript(&format!("display notification {} with title {}", as_str(message), as_str(title)));
}

/// Show an alert and wait for OK (best effort).
pub fn alert(title: &str, message: &str) {
    let _ = osascript(&format!("display alert {} message {} as critical", as_str(title), as_str(message)));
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
{RETURNS}		</dict>
	</array>
</dict>
</plist>
"#;

const SERVICE_RETURNS_TEXT: &str = "\t\t\t<key>NSReturnTypes</key>\n\t\t\t<array>\n\t\t\t\t<string>public.utf8-plain-text</string>\n\t\t\t</array>\n";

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
		<string>{OUTPUT}</string>
		<key>presentationMode</key>
		<integer>11</integer>
		<key>processesInput</key>
		<false/>
		<key>serviceApplicationBundleID</key>
		<string>com.apple.Pages</string>
		<key>serviceInputTypeIdentifier</key>
		<string>com.apple.Automator.nothing</string>
		<key>serviceOutputTypeIdentifier</key>
		<string>{OUTPUT}</string>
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
    fn formatted_copy_maps_to_original() {
        let dir = tempfile::tempdir().unwrap();
        let orig = dir.path().join("Thesis.pages");
        let copy = dir.path().join("Thesis (formatted).pages");
        assert_eq!(original_of(&copy), None, "original missing");
        std::fs::write(&orig, "").unwrap();
        assert_eq!(original_of(&copy), Some(orig.clone()));
        assert_eq!(original_of(&orig), None);
    }

    #[test]
    fn workflow_is_valid_plist() {
        let (a, b) = service_plists("n", "x", true);
        let (c, d) = service_plists("n", "x", false);
        assert!(a.contains("NSReturnTypes") && !c.contains("NSReturnTypes"));
        assert!(b.contains("Automator.text") && d.contains("Automator.nothing") && !d.contains("Automator.text"));
        let dir = tempfile::tempdir().unwrap();
        for (i, p) in [&a, &b, &c, &d].into_iter().enumerate() {
            let f = dir.path().join(format!("{i}.plist"));
            std::fs::write(&f, p).unwrap();
            let lint = Command::new("/usr/bin/plutil").arg("-lint").arg(&f).output().unwrap();
            assert!(lint.status.success(), "{}", String::from_utf8_lossy(&lint.stdout));
        }
        for p in [a, b, c, d] {
            assert!(!p.contains('{'), "unfilled template field");
            assert!(p.starts_with("<?xml") && p.trim_end().ends_with("</plist>"));
            assert_eq!(p.matches("<dict>").count(), p.matches("</dict>").count());
            assert_eq!(p.matches("<array>").count(), p.matches("</array>").count());
        }
    }
}
