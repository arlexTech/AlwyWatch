// SPDX-License-Identifier: AGPL-3.0-or-later
//! Keeps the translation catalogs in /i18n in step with the code (docs/i18n.md).
//!
//! ```text
//! cargo run -p i18n-catalogs -- extract
//!     collect every translatable text into i18n/alwywatch.pot and add new ones
//!     (untranslated) to each i18n/<lang>.po
//! cargo run -p i18n-catalogs -- check
//!     fail if the template is stale or a translation breaks a placeholder; print how
//!     complete each language is
//! cargo run -p i18n-catalogs -- new <code> "<Name>" "<Plural-Forms>"
//!     start a language, e.g.: new de Deutsch "nplurals=2; plural=(n != 1);"
//!     (the Plural-Forms line of any language: see docs/i18n.md)
//! ```
//!
//! What counts as translatable: tr("…") and trn("…", "…", …) in Kotlin, Swift and Rust (also
//! tr!/trn!), tr_in!(lang, "…") in the server, and @tr("…") / @tr("…" | "…" % n) in Slint.

// A command-line tool: printing is what it does (the apps must not, hence the workspace lint).
#![allow(clippy::print_stdout)]

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

const USAGE: &str =
    "usage: i18n-catalogs [extract | check | new <code> \"<Name>\" \"<Plural-Forms>\"]";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Kotlin,
    Rust,
    Slint,
    Po,
}

/// (folder, extension, how its strings are written). Swift's tr("…", [...]) / trn("…", "…", n)
/// read like Kotlin's.
const SOURCES: &[(&str, &str, Lang)] = &[
    ("android/app/src/main/java", "kt", Lang::Kotlin),
    ("core", "rs", Lang::Rust),
    ("desktop/src", "rs", Lang::Rust),
    ("web/src", "rs", Lang::Rust),
    ("desktop/ui", "slint", Lang::Slint),
    ("server/src", "rs", Lang::Rust),
    ("ios/AlwyWatch", "swift", Lang::Kotlin),
];
const SKIP: &[&str] = &["core/i18n"];

/// A string literal: its content in group 1 (escapes kept, newlines allowed).
const STR: &str = r#""((?:[^"\\]|\\.)*)""#;

fn patterns(lang: Lang) -> &'static [Regex] {
    fn build(list: &[String]) -> Vec<Regex> {
        list.iter()
            .map(|p| Regex::new(&format!("(?s){p}")).expect("valid pattern"))
            .collect()
    }
    static KOTLIN: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        build(&[
            format!(r"\btrn\(\s*{STR}\s*,\s*{STR}"),
            format!(r"\btr\(\s*{STR}"),
        ])
    });
    static RUST: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        build(&[
            format!(r"\btrn_in\(\s*[^,()]+,\s*{STR}\s*,\s*{STR}"),
            format!(r"\btr_in!\(\s*[^,()]+,\s*{STR}"),
            format!(r"\btrn!?\(\s*{STR}\s*,\s*{STR}"),
            format!(r"\btr!?\(\s*{STR}"),
        ])
    });
    static SLINT: LazyLock<Vec<Regex>> = LazyLock::new(|| {
        build(&[
            format!(r"@tr\(\s*{STR}\s*\|\s*{STR}"),
            format!(r"@tr\(\s*{STR}"),
        ])
    });
    match lang {
        Lang::Kotlin => &KOTLIN,
        Lang::Rust => &RUST,
        Lang::Slint => &SLINT,
        Lang::Po => &[],
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn i18n_dir() -> PathBuf {
    root().join("i18n")
}

fn pot_path() -> PathBuf {
    i18n_dir().join("alwywatch.pot")
}

/// A file's text with its line ends made "\n" (as Python's text mode read them).
fn read(path: &Path) -> String {
    let s = std::fs::read_to_string(path).unwrap_or_default();
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// The literal's text: escapes resolved the way the source language means them.
fn unescape(s: &str, lang: Lang) -> String {
    let c: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        if c[i] != '\\' {
            out.push(c[i]);
            i += 1;
            continue;
        }
        let Some(&n) = c.get(i + 1) else {
            out.push('\\');
            break;
        };
        // Rust: backslash-newline joins lines, skipping the indentation.
        if n == '\n' {
            i += 2;
            while i < c.len() && matches!(c[i], ' ' | '\t' | '\n') {
                i += 1;
            }
            continue;
        }
        if n == 'u' && lang == Lang::Rust {
            let close = c[i..].iter().position(|&x| x == '}').map(|p| p + i);
            if let Some(j) = close {
                let hex: String = c[i + 3..j].iter().collect();
                if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(ch);
                }
                i = j + 1;
                continue;
            }
        }
        if n == 'u' && lang == Lang::Kotlin && i + 6 <= c.len() {
            let hex: String = c[i + 2..i + 6].iter().collect();
            if let Some(ch) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                out.push(ch);
            }
            i += 6;
            continue;
        }
        match n {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            '"' | '\\' | '$' | '{' | '\'' => out.push(n),
            other => {
                out.push('\\');
                out.push(other);
            }
        }
        i += 2;
    }
    out
}

/// Every translatable text, in first-seen order.
struct Found {
    order: Vec<String>,
    entries: HashMap<String, Entry>,
}

struct Entry {
    plural: Option<String>,
    refs: Vec<String>,
}

/// Files under `dir` with extension `ext`, in the order Python's sorted(rglob) gave them
/// (path components compared one by one).
fn files(dir: &Path, ext: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let Ok(t) = e.file_type() else { continue };
            let p = e.path();
            if t.is_dir() {
                walk(&p, ext, out);
            } else if t.is_file() && p.extension().is_some_and(|x| x == ext) {
                out.push(p);
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, ext, &mut out);
    out.sort_by(|a, b| {
        let parts = |p: &Path| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        parts(a).cmp(&parts(b))
    });
    out
}

fn collect() -> Found {
    let root = root();
    let mut found = Found {
        order: Vec::new(),
        entries: HashMap::new(),
    };
    for &(base, ext, lang) in SOURCES {
        for path in files(&root.join(base), ext) {
            let rel = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            if SKIP.iter().any(|s| rel.starts_with(s))
                || rel.contains("/build/")
                || rel.contains("/target/")
            {
                continue;
            }
            let text = read(&path);
            let mut taken: Vec<(usize, usize)> = Vec::new();
            for pat in patterns(lang) {
                for m in pat.captures_iter(&text) {
                    let whole = m.get(0).expect("match");
                    // The singular of a plural already counted.
                    if taken
                        .iter()
                        .any(|&(a, b)| a <= whole.start() && whole.start() < b)
                    {
                        continue;
                    }
                    taken.push((whole.start(), whole.end()));
                    let msgid = unescape(&m[1], lang);
                    let plural = m.get(2).map(|p| unescape(p.as_str(), lang));
                    if msgid.trim().is_empty() {
                        continue;
                    }
                    let e = found.entries.entry(msgid.clone()).or_insert_with(|| {
                        found.order.push(msgid.clone());
                        Entry {
                            plural: plural.clone(),
                            refs: Vec::new(),
                        }
                    });
                    if plural.is_some() && e.plural.is_none() {
                        e.plural = plural;
                    }
                    // The file only, no line: moving code must not make the template stale
                    // (CI checks it is up to date).
                    if !e.refs.contains(&rel) {
                        e.refs.push(rel.clone());
                    }
                }
            }
        }
    }
    found
}

fn quote(s: &str) -> String {
    let s = s
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\t', "\\t");
    if !s.contains('\n') {
        return format!("\"{s}\"");
    }
    let parts: Vec<&str> = s.split('\n').collect();
    let mut lines: Vec<String> = parts[..parts.len() - 1]
        .iter()
        .map(|p| format!("{p}\\n"))
        .collect();
    if let Some(last) = parts.last().filter(|l| !l.is_empty()) {
        lines.push((*last).to_owned());
    }
    let body: Vec<String> = lines.iter().map(|l| format!("\"{l}\"")).collect();
    format!("\"\"\n{}", body.join("\n"))
}

#[derive(Clone)]
struct PoEntry {
    msgid: String,
    plural: Option<String>,
    msgstr: Vec<String>,
    fuzzy: bool,
    obsolete: bool,
}

/// A catalog: its header (the empty msgid's text) and its entries, in file order.
struct Po {
    header: String,
    order: Vec<String>,
    entries: HashMap<String, PoEntry>,
}

fn parse_po(path: &Path) -> Po {
    static FIELD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^(msgid_plural|msgid|msgstr(?:\[(\d+)\])?)\s+(".*")$"#).expect("valid")
    });
    #[derive(Clone, Copy)]
    enum Field {
        Msgid,
        Plural,
        Msgstr(usize),
    }
    let mut po = Po {
        header: String::new(),
        order: Vec::new(),
        entries: HashMap::new(),
    };
    let mut cur: Option<PoEntry> = None;
    let mut field = Field::Msgid;
    let mut fuzzy = false;
    let done = |cur: &mut Option<PoEntry>, po: &mut Po| {
        let Some(c) = cur.take() else { return };
        if c.msgid.is_empty() && !c.obsolete {
            po.header = c.msgstr.first().cloned().unwrap_or_default();
        } else if !c.msgid.is_empty() {
            if !po.entries.contains_key(&c.msgid) {
                po.order.push(c.msgid.clone());
            }
            po.entries.insert(c.msgid.clone(), c);
        }
    };
    let text = read(path);
    for raw in text.lines() {
        let mut line = raw.trim();
        let obsolete = line.starts_with("#~");
        if obsolete {
            line = line[2..].trim();
        }
        if line.is_empty() {
            done(&mut cur, &mut po);
            fuzzy = false;
            continue;
        }
        if line.starts_with("#,") {
            fuzzy = line.contains("fuzzy");
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if let Some(m) = FIELD.captures(line) {
            let quoted = &m[3];
            let val = unescape(&quoted[1..quoted.len() - 1], Lang::Po);
            match &m[1] {
                "msgid" => {
                    done(&mut cur, &mut po);
                    cur = Some(PoEntry {
                        msgid: val,
                        plural: None,
                        msgstr: Vec::new(),
                        fuzzy,
                        obsolete,
                    });
                    fuzzy = false;
                    field = Field::Msgid;
                }
                "msgid_plural" => {
                    if let Some(c) = cur.as_mut() {
                        c.plural = Some(val);
                    }
                    field = Field::Plural;
                }
                _ => {
                    let i = m.get(2).and_then(|x| x.as_str().parse().ok()).unwrap_or(0);
                    if let Some(c) = cur.as_mut() {
                        while c.msgstr.len() <= i {
                            c.msgstr.push(String::new());
                        }
                        c.msgstr[i] = val;
                    }
                    field = Field::Msgstr(i);
                }
            }
        } else if line.starts_with('"')
            && let Some(c) = cur.as_mut()
        {
            let val = unescape(&line[1..line.len().saturating_sub(1).max(1)], Lang::Po);
            match field {
                Field::Msgid => c.msgid.push_str(&val),
                Field::Plural => c.plural.get_or_insert_with(String::new).push_str(&val),
                Field::Msgstr(i) => {
                    if let Some(s) = c.msgstr.get_mut(i) {
                        s.push_str(&val);
                    }
                }
            }
        }
    }
    done(&mut cur, &mut po);
    po
}

fn nplurals(header: &str) -> usize {
    static N: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"nplurals\s*=\s*(\d+)").expect("valid"));
    N.captures(header)
        .and_then(|m| m[1].parse().ok())
        .unwrap_or(2)
}

struct Write<'a> {
    msgid: &'a str,
    plural: Option<&'a str>,
    msgstr: &'a [String],
    refs: &'a [String],
    fuzzy: bool,
    obsolete: bool,
    n: usize,
}

fn write_entry(out: &mut Vec<String>, w: Write) {
    let p = if w.obsolete { "#~ " } else { "" };
    for r in w.refs.iter().take(3) {
        out.push(format!("#: {r}"));
    }
    if w.fuzzy {
        out.push("#, fuzzy".into());
    }
    let mut field = |name: &str, value: &str| {
        for (i, l) in quote(value).split('\n').enumerate() {
            out.push(if i == 0 {
                format!("{p}{name} {l}")
            } else {
                format!("{p}{l}")
            });
        }
    };
    field("msgid", w.msgid);
    match w.plural {
        Some(plural) => {
            field("msgid_plural", plural);
            for i in 0..w.n {
                field(
                    &format!("msgstr[{i}]"),
                    w.msgstr.get(i).map_or("", String::as_str),
                );
            }
        }
        None => field("msgstr", w.msgstr.first().map_or("", String::as_str)),
    }
    out.push(String::new());
}

fn pot_text(found: &Found) -> String {
    let mut out: Vec<String> = [
        "# Template: every translatable text of AlwyWatch. Generated by `cargo run -p i18n-catalogs -- extract`;",
        "# do not edit. Translations live next to it, one <lang>.po per language.",
        "msgid \"\"",
        "msgstr \"\"",
        "\"Content-Type: text/plain; charset=UTF-8\\n\"",
        "",
    ]
    .map(String::from)
    .to_vec();
    for msgid in &found.order {
        let e = &found.entries[msgid];
        write_entry(
            &mut out,
            Write {
                msgid,
                plural: e.plural.as_deref(),
                msgstr: &[],
                refs: &e.refs,
                fuzzy: false,
                obsolete: false,
                n: 2,
            },
        );
    }
    out.join("\n")
}

fn merge(path: &Path, found: &Found) {
    let old = parse_po(path);
    let n = nplurals(&old.header);
    let mut out: Vec<String> = Vec::new();
    // The file's own comment lines on top (its language, licence).
    for l in read(path).lines() {
        if l.starts_with('#')
            && !l.starts_with("#~")
            && !l.starts_with("#:")
            && !l.starts_with("#,")
        {
            out.push(l.to_owned());
        } else {
            break;
        }
    }
    out.push("msgid \"\"".into());
    out.push("msgstr \"\"".into());
    out.extend(
        old.header
            .split('\n')
            .filter(|h| !h.is_empty())
            .map(|h| format!("\"{h}\\n\"")),
    );
    out.push(String::new());
    for msgid in &found.order {
        let e = &found.entries[msgid];
        let o = old.entries.get(msgid);
        let msgstr: &[String] = match o {
            Some(o) if o.plural.is_none() == e.plural.is_none() => &o.msgstr,
            _ => &[],
        };
        write_entry(
            &mut out,
            Write {
                msgid,
                plural: e.plural.as_deref(),
                msgstr,
                refs: &e.refs,
                fuzzy: o.is_some_and(|o| o.fuzzy),
                obsolete: false,
                n,
            },
        );
    }
    // Translations no text uses any more stay, commented out (a text may come back).
    for msgid in &old.order {
        let o = &old.entries[msgid];
        if !found.entries.contains_key(msgid) && o.msgstr.iter().any(|s| !s.is_empty()) {
            write_entry(
                &mut out,
                Write {
                    msgid,
                    plural: o.plural.as_deref(),
                    msgstr: &o.msgstr,
                    refs: &[],
                    fuzzy: false,
                    obsolete: true,
                    n,
                },
            );
        }
    }
    write(path, &out.join("\n"));
}

fn write(path: &Path, text: &str) {
    if let Err(e) = std::fs::write(path, text) {
        eprintln!("{}: {e}", path.display());
        std::process::exit(1);
    }
}

fn placeholders(s: &str) -> BTreeSet<String> {
    static P: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[a-zA-Z0-9_]*\}").expect("valid"));
    P.find_iter(s).map(|m| m.as_str().to_owned()).collect()
}

fn po_files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(i18n_dir())
        .map(|rd| {
            rd.flatten()
                .map(|e| e.path())
                .filter(|p| p.extension().is_some_and(|x| x == "po"))
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

fn check(found: &Found) -> bool {
    let mut ok = true;
    let pot = pot_path();
    if !pot.exists() || read(&pot) != pot_text(found) {
        println!("i18n/alwywatch.pot is out of date: run `cargo run -p i18n-catalogs -- extract`");
        ok = false;
    }
    for po in po_files() {
        let cat = parse_po(&po);
        let name = po.file_name().unwrap_or_default().to_string_lossy();
        let stem = po.file_stem().unwrap_or_default().to_string_lossy();
        let done: Vec<&PoEntry> = cat
            .order
            .iter()
            .map(|k| &cat.entries[k])
            .filter(|e| found.entries.contains_key(&e.msgid) && !e.obsolete)
            .filter(|e| !e.msgstr.is_empty() && e.msgstr.iter().all(|s| !s.is_empty()) && !e.fuzzy)
            .collect();
        for e in &done {
            let want = placeholders(&e.msgid);
            for (i, s) in e.msgstr.iter().enumerate() {
                let reference = if i > 0 {
                    placeholders(e.plural.as_deref().unwrap_or(&e.msgid))
                } else {
                    want.clone()
                };
                let got = placeholders(s);
                let allowed: BTreeSet<_> = want.union(&reference).cloned().collect();
                // A singular form may leave out {n} ("un titre"); nothing else may be lost or
                // made up.
                let made_up = got.difference(&allowed).next().is_some();
                let lost = reference
                    .difference(&got)
                    .any(|p| !(e.plural.is_some() && p == "{n}"));
                if made_up || lost {
                    println!("{name}: placeholders differ in {:?} → {s:?}", e.msgid);
                    ok = false;
                }
            }
        }
        let total = found.order.len();
        let pct = 100 * done.len() / total.max(1);
        println!("{stem}: {}/{total} translated ({pct}%)", done.len());
    }
    ok
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map_or("check", String::as_str);
    let found = collect();
    match (cmd, args.len()) {
        ("extract", _) => {
            write(&pot_path(), &pot_text(&found));
            for po in po_files() {
                merge(&po, &found);
            }
            println!("{} texts", found.order.len());
            check(&found);
            ExitCode::SUCCESS
        }
        ("check", _) => {
            if check(&found) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        ("new", 4) => {
            let (code, name, forms) = (&args[1], &args[2], &args[3]);
            static FORMS: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^\s*nplurals\s*=\s*\d+\s*;\s*plural\s*=.+;?\s*$").expect("valid")
            });
            if !FORMS.is_match(forms) {
                eprintln!("Plural-Forms looks like \"nplurals=2; plural=(n != 1);\"");
                return ExitCode::FAILURE;
            }
            let forms = format!("{};", forms.trim().trim_end_matches(';'));
            let path = i18n_dir().join(format!("{code}.po"));
            if path.exists() {
                eprintln!("{} exists", path.display());
                return ExitCode::FAILURE;
            }
            write(
                &path,
                &format!(
                    "# {name} translation of AlwyWatch.\n# SPDX-License-Identifier: AGPL-3.0-or-later\n\
                     msgid \"\"\nmsgstr \"\"\n\"Language: {code}\\n\"\n\"X-Language-Name: {name}\\n\"\n\
                     \"MIME-Version: 1.0\\n\"\n\"Content-Type: text/plain; charset=UTF-8\\n\"\n\
                     \"Content-Transfer-Encoding: 8bit\\n\"\n\"Plural-Forms: {forms}\\n\"\n"
                ),
            );
            merge(&path, &found);
            println!("created i18n/{code}.po; translate it, then rebuild");
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{USAGE}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unescapes_each_language() {
        assert_eq!(unescape(r#"a\"b\\c\nd"#, Lang::Rust), "a\"b\\c\nd");
        assert_eq!(unescape(r"\u{e9}t\u{e9}", Lang::Rust), "été");
        assert_eq!(unescape(r"été", Lang::Kotlin), "été");
        assert_eq!(unescape("one \\\n    two", Lang::Rust), "one two");
        assert_eq!(unescape(r"\$x", Lang::Kotlin), "$x");
        // In a catalog, \u stays as written.
        assert_eq!(unescape(r"é", Lang::Po), r"é");
    }

    #[test]
    fn quotes_like_gettext() {
        assert_eq!(quote("a \"b\""), r#""a \"b\"""#);
        assert_eq!(quote("one\ntwo"), "\"\"\n\"one\\n\"\n\"two\"");
        assert_eq!(quote("one\n"), "\"\"\n\"one\\n\"");
    }

    #[test]
    fn finds_plurals_once_and_singulars() {
        let text = r#"trn!("{n} day", "{n} days", n); tr!("Hello"); x.tr("Not this")"#;
        let mut seen = Vec::new();
        let mut taken: Vec<(usize, usize)> = Vec::new();
        for pat in patterns(Lang::Rust) {
            for m in pat.captures_iter(text) {
                let w = m.get(0).unwrap();
                if taken.iter().any(|&(a, b)| a <= w.start() && w.start() < b) {
                    continue;
                }
                taken.push((w.start(), w.end()));
                seen.push((m[1].to_owned(), m.get(2).map(|p| p.as_str().to_owned())));
            }
        }
        assert_eq!(
            seen,
            vec![
                ("{n} day".into(), Some("{n} days".into())),
                ("Hello".into(), None),
                ("Not this".into(), None),
            ]
        );
    }

    #[test]
    fn placeholders_are_found() {
        let p = placeholders("{n} of {total} · {}");
        assert_eq!(
            p.into_iter().collect::<Vec<_>>(),
            vec!["{n}", "{total}", "{}"]
        );
    }
}
