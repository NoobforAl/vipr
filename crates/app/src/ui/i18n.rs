//! Interface languages.
//!
//! The English text is the key (`tr!` / `trn!`, from the `i18n-macros` crate): a language file
//! (`locales/<code>.json`) maps English text to its translation, and anything missing stays English. A plural is
//! keyed by its English singular and lists the forms the language needs (`one`, `few`, `other`, ...).
//!
//! Persian and Arabic are written right to left: [`row!`] and [`row()`] (used instead of iced's) put a row's items
//! in reverse order then, which mirrors the whole layout. Text keeps iced's own handling, which already aligns an
//! RTL paragraph to the right; giving it an alignment explicitly breaks short RTL lines (spikes/rtl).

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced::widget::{Column, Container, Row};
use iced::{Alignment, Element};

pub use i18n_macros::{tr, trn};

/// An interface language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// BCP 47 code, as saved in the settings.
    pub code: &'static str,
    /// The language's name in itself, for the picker.
    pub native: &'static str,
    pub rtl: bool,
    json: &'static str,
}

impl std::fmt::Display for Language {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.native)
    }
}

pub const LANGUAGES: [Language; 8] = [
    Language {
        code: "en",
        native: "English",
        rtl: false,
        json: "{}",
    },
    Language {
        code: "fa",
        native: "فارسی",
        rtl: true,
        json: include_str!("../../locales/fa.json"),
    },
    Language {
        code: "ar",
        native: "العربية",
        rtl: true,
        json: include_str!("../../locales/ar.json"),
    },
    Language {
        code: "es",
        native: "Español",
        rtl: false,
        json: include_str!("../../locales/es.json"),
    },
    Language {
        code: "fr",
        native: "Français",
        rtl: false,
        json: include_str!("../../locales/fr.json"),
    },
    Language {
        code: "de",
        native: "Deutsch",
        rtl: false,
        json: include_str!("../../locales/de.json"),
    },
    Language {
        code: "zh",
        native: "中文 (简体)",
        rtl: false,
        json: include_str!("../../locales/zh.json"),
    },
    Language {
        code: "ru",
        native: "Русский",
        rtl: false,
        json: include_str!("../../locales/ru.json"),
    },
];

enum Entry {
    Text(String),
    /// Plural forms by CLDR category.
    Plural(HashMap<String, String>),
}

type Catalog = HashMap<String, Entry>;

/// Reads a language file. In a right-to-left language every text is isolated (`engine::lang::isolate_rtl`): iced
/// places a paragraph whose base direction is right to left at the wrong spot, or off its widget (spikes/rtl), so
/// each line gets a left-to-right base and keeps its own direction inside the isolate. Layout mirroring comes from
/// [`row()`], [`column()`] and [`container()`] instead.
fn parse(json: &str, rtl: bool) -> Catalog {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str(json) else {
        return Catalog::new();
    };
    let shape = |s: &str| {
        if rtl {
            engine::lang::isolate_rtl(s)
        } else {
            s.to_string()
        }
    };
    map.into_iter()
        .filter_map(|(k, v)| match v {
            serde_json::Value::String(s) if !s.is_empty() => Some((k, Entry::Text(shape(&s)))),
            serde_json::Value::Object(forms) => Some((
                k,
                Entry::Plural(
                    forms
                        .into_iter()
                        .filter_map(|(c, f)| Some((c, shape(f.as_str()?))))
                        .collect(),
                ),
            )),
            _ => None,
        })
        .collect()
}

/// Every language's catalog, read once and kept for the life of the program, so lookups can hand out `'static`
/// text.
fn catalogs() -> &'static [Catalog] {
    static ALL: OnceLock<Vec<Catalog>> = OnceLock::new();
    ALL.get_or_init(|| LANGUAGES.iter().map(|l| parse(l.json, l.rtl)).collect())
}

static CURRENT: AtomicUsize = AtomicUsize::new(0);

/// Switches the interface to `code`; an unknown code means English.
pub fn set(code: &str) {
    let index = LANGUAGES.iter().position(|l| l.code == code).unwrap_or(0);
    CURRENT.store(index, Ordering::Relaxed);
}

pub fn current() -> &'static Language {
    &LANGUAGES[CURRENT.load(Ordering::Relaxed).min(LANGUAGES.len() - 1)]
}

/// The interface reads right to left.
pub fn rtl() -> bool {
    current().rtl
}

/// The language of the system, if ViPr has it, else English.
pub fn system_language() -> &'static str {
    let locale = sys_locale::get_locale().unwrap_or_default().to_lowercase();
    let primary = locale.split(['-', '_']).next().unwrap_or("");
    LANGUAGES
        .iter()
        .find(|l| l.code == primary)
        .map_or("en", |l| l.code)
}

fn text_in(index: usize, key: &'static str) -> &'static str {
    match catalogs().get(index).and_then(|c| c.get(key)) {
        Some(Entry::Text(t)) => t.as_str(),
        _ => key,
    }
}

/// `key` in the current language (English when it has no translation). Called by `tr!`.
pub fn lookup(key: &'static str) -> &'static str {
    text_in(CURRENT.load(Ordering::Relaxed), key)
}

/// The CLDR plural category of `n` in the language `code` (cardinal, whole numbers).
pub fn category(code: &str, n: u64) -> &'static str {
    match code {
        "zh" => "other",
        "fr" | "fa" => {
            if n <= 1 {
                "one"
            } else {
                "other"
            }
        }
        "ru" => {
            let (m10, m100) = (n % 10, n % 100);
            if m10 == 1 && m100 != 11 {
                "one"
            } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
                "few"
            } else {
                "many"
            }
        }
        "ar" => match (n, n % 100) {
            (0, _) => "zero",
            (1, _) => "one",
            (2, _) => "two",
            (_, 3..=10) => "few",
            (_, 11..=99) => "many",
            _ => "other",
        },
        _ => {
            if n == 1 {
                "one"
            } else {
                "other"
            }
        }
    }
}

fn plural_in(index: usize, n: u64, one: &'static str, other: &'static str) -> &'static str {
    let lang = &LANGUAGES[index.min(LANGUAGES.len() - 1)];
    let english = if n == 1 { one } else { other };
    match catalogs().get(index).and_then(|c| c.get(one)) {
        Some(Entry::Plural(forms)) => forms
            .get(category(lang.code, n))
            .or_else(|| forms.get("other"))
            .map_or(english, String::as_str),
        _ => english,
    }
}

/// The form of a plural for `n`, as a template. Called by `trn!`.
pub fn plural(n: u64, one: &'static str, other: &'static str) -> &'static str {
    plural_in(CURRENT.load(Ordering::Relaxed), n, one, other)
}

/// Puts `values` into the `{key}` placeholders of `template`, and turns `{{` / `}}` into braces. Called by `tr!`.
pub fn fill(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 16);
    let mut rest = template;
    while let Some(i) = rest.find(['{', '}']) {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
        } else if let Some(end) = tail.starts_with('{').then(|| tail.find('}')).flatten() {
            let key = &tail[1..end];
            match values.iter().find(|(k, _)| *k == key) {
                Some((_, v)) => out.push_str(v),
                None => out.push_str(&tail[..=end]),
            }
            rest = &tail[end + 1..];
        } else {
            out.push_str(&tail[..1]);
            rest = &tail[1..];
        }
    }
    out.push_str(rest);
    out
}

/// A row in reading order: its items reversed when the interface reads right to left.
pub fn row<'a, M>(children: impl IntoIterator<Item = Element<'a, M>>) -> Row<'a, M> {
    let mut items: Vec<Element<'a, M>> = children.into_iter().collect();
    if rtl() {
        items.reverse();
    }
    Row::with_children(items)
}

/// iced's `row!` in reading order (see [`row()`]). Imported as `row`, next to the function of that name.
macro_rules! dir_row {
    () => {
        iced::widget::Row::new()
    };
    ($($x:expr),+ $(,)?) => {
        $crate::i18n::row([$(iced::Element::from($x)),+])
    };
}
pub(crate) use dir_row as row;

/// A column whose items line up on the reading side: the right when the interface reads right to left. An
/// `align_x` set afterwards still wins.
pub fn column<'a, M>(children: impl IntoIterator<Item = Element<'a, M>>) -> Column<'a, M> {
    let column = Column::with_children(children);
    if rtl() {
        column.align_x(Alignment::End)
    } else {
        column
    }
}

/// iced's `text` module (`text::Shaping` ...), so `use crate::i18n::text` brings both it and the function below.
pub mod text {
    pub use iced::widget::text::*;
}

/// Text on the reading side. In a right-to-left interface each line is isolated (see [`parse`]) so it can be
/// aligned to the right without iced misplacing it; a left-to-right interface gets iced's text unchanged. An
/// alignment set afterwards still wins.
pub fn text<'a>(content: impl iced::widget::text::IntoFragment<'a>) -> iced::widget::Text<'a> {
    let fragment = content.into_fragment();
    if rtl() {
        iced::widget::Text::new(engine::lang::isolate_rtl(&fragment))
            .align_x(iced::widget::text::Alignment::Right)
    } else {
        iced::widget::Text::new(fragment)
    }
}

/// iced's `container` module (`container::Style` ...), so `use crate::i18n::container` brings both it and the
/// function below.
pub mod container {
    pub use iced::widget::container::*;
}

/// A container whose content sits on the reading side when it is narrower than the container: the right when the
/// interface reads right to left. An alignment set afterwards still wins.
pub fn container<'a, M>(content: impl Into<Element<'a, M>>) -> Container<'a, M> {
    let container = Container::new(content);
    if rtl() {
        container.align_x(iced::alignment::Horizontal::Right)
    } else {
        container
    }
}

/// iced's `column!` lined up on the reading side (see [`column()`]).
macro_rules! dir_column {
    () => {
        $crate::i18n::column(::std::iter::empty())
    };
    ($($x:expr),+ $(,)?) => {
        $crate::i18n::column([$(iced::Element::from($x)),+])
    };
}
pub(crate) use dir_column as column;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placeholders_are_filled_by_name_in_any_order_and_braces_survive() {
        let v = [("a", "1".to_string()), ("b", "2".to_string())];
        assert_eq!(fill("{b} then {a}", &v), "2 then 1");
        assert_eq!(fill("{{a}} {a} {missing}", &v), "{a} 1 {missing}");
        assert_eq!(fill("no holes", &v), "no holes");
    }

    #[test]
    fn plural_categories_follow_cldr() {
        let ru: Vec<_> = [1, 2, 5, 11, 21, 22, 25, 112]
            .iter()
            .map(|&n| category("ru", n))
            .collect();
        assert_eq!(
            ru,
            ["one", "few", "many", "many", "one", "few", "many", "many"]
        );
        let ar: Vec<_> = [0, 1, 2, 3, 11, 100, 102]
            .iter()
            .map(|&n| category("ar", n))
            .collect();
        assert_eq!(ar, ["zero", "one", "two", "few", "many", "other", "other"]);
        assert_eq!(
            (category("fr", 0), category("en", 0), category("zh", 1)),
            ("one", "other", "other")
        );
    }

    #[test]
    fn english_is_the_key_and_a_missing_translation_falls_back_to_it() {
        assert_eq!(text_in(0, "Add files"), "Add files");
        assert_eq!(
            text_in(1, "no such text in any catalog"),
            "no such text in any catalog"
        );
        assert_eq!(plural_in(0, 1, "{n} file", "{n} files"), "{n} file");
        assert_eq!(plural_in(0, 3, "{n} file", "{n} files"), "{n} files");
    }

    /// Every `tr!` / `trn!` text in the source, as the program sees it (escapes resolved).
    fn source_keys() -> Vec<(String, Option<String>)> {
        fn unescape(raw: &str) -> String {
            let mut out = String::new();
            let mut chars = raw.chars().peekable();
            while let Some(c) = chars.next() {
                if c != '\\' {
                    out.push(c);
                    continue;
                }
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('\'') => out.push('\''),
                    Some('u') => {
                        let hex: String =
                            chars.by_ref().skip(1).take_while(|&c| c != '}').collect();
                        if let Some(ch) =
                            u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                        {
                            out.push(ch);
                        }
                    }
                    // a line continuation: the newline and the next line's indent are not part of the text
                    Some('\n' | '\r') => {
                        while chars.peek().is_some_and(|c| c.is_whitespace()) {
                            chars.next();
                        }
                    }
                    Some(other) => out.push(other),
                    None => {}
                }
            }
            out
        }
        let lit = r#""((?:[^"\\]|\\.|\\\r?\n)*)""#;
        let one = format!(r"\btr!\(\s*{lit}");
        let two = format!(r"\btrn!\([^,]+,\s*{lit}\s*,\s*{lit}");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut keys = Vec::new();
        let mut stack = vec![dir];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    // a Windows checkout may have CRLF line endings, which the split below does not expect
                    let src = std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n");
                    // only the test module is left out: a `#[cfg(test)]` helper higher up must not hide the code after it
                    let src = src.split("\n#[cfg(test)]\nmod ").next().unwrap_or("");
                    for c in simple_regex::captures(&one, src) {
                        keys.push((unescape(&c[0]), None));
                    }
                    for c in simple_regex::captures(&two, src) {
                        keys.push((unescape(&c[0]), Some(unescape(&c[1]))));
                    }
                }
            }
        }
        keys.sort();
        keys.dedup();
        keys
    }

    /// A tiny matcher for the two patterns above, so the tests need no regex crate: finds `tr!(` / `trn!(` and
    /// reads the string literals that follow.
    mod simple_regex {
        pub fn captures(pattern: &str, src: &str) -> Vec<Vec<String>> {
            let plural = pattern.contains("trn!");
            let start = if plural { "trn!(" } else { "tr!(" };
            let mut out = Vec::new();
            let mut at = 0;
            while let Some(i) = src[at..].find(start) {
                let pos = at + i;
                at = pos + start.len();
                // only the macro itself: not the tail of `include_str!(` and the like
                if src[..pos]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_alphanumeric() || c == '_')
                {
                    continue;
                }
                let mut rest = &src[at..];
                if plural {
                    // skip the count expression, up to the first comma outside brackets
                    let mut depth = 0i32;
                    let mut cut = None;
                    for (j, ch) in rest.char_indices() {
                        match ch {
                            '(' | '[' | '{' => depth += 1,
                            ')' | ']' | '}' => depth -= 1,
                            ',' if depth == 0 => {
                                cut = Some(j + 1);
                                break;
                            }
                            _ => {}
                        }
                    }
                    let Some(c) = cut else { continue };
                    rest = &rest[c..];
                }
                let mut lits = Vec::new();
                for _ in 0..(if plural { 2 } else { 1 }) {
                    let trimmed = rest.trim_start();
                    let Some(body) = trimmed.strip_prefix('"') else {
                        break;
                    };
                    let mut end = None;
                    let mut escaped = false;
                    for (j, ch) in body.char_indices() {
                        match ch {
                            _ if escaped => escaped = false,
                            '\\' => escaped = true,
                            '"' => {
                                end = Some(j);
                                break;
                            }
                            _ => {}
                        }
                    }
                    let Some(e) = end else { break };
                    lits.push(body[..e].to_string());
                    rest = body[e + 1..].trim_start().trim_start_matches(',');
                }
                if lits.len() == if plural { 2 } else { 1 } {
                    out.push(lits);
                }
            }
            out
        }
    }

    fn holes(s: &str) -> Vec<String> {
        let mut out: Vec<String> = s
            .replace("{{", "")
            .replace("}}", "")
            .split('{')
            .skip(1)
            .filter_map(|p| p.split_once('}').map(|(h, _)| h.to_string()))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Writes every text to translate to `VIPR_I18N_KEYS` (a JSON list), for translators. Does nothing without it.
    #[test]
    fn export_keys_when_asked() {
        let Some(path) = std::env::var_os("VIPR_I18N_KEYS") else {
            return;
        };
        let list: Vec<serde_json::Value> = source_keys()
            .into_iter()
            .map(|(one, other)| match other {
                Some(o) => serde_json::json!({"one": one, "other": o}),
                None => serde_json::json!(one),
            })
            .collect();
        std::fs::write(path, serde_json::to_string_pretty(&list).unwrap()).unwrap();
    }

    #[test]
    fn every_language_has_every_text_with_the_same_placeholders() {
        let keys = source_keys();
        assert!(
            keys.len() > 100,
            "found only {} texts in the source",
            keys.len()
        );
        let mut problems = Vec::new();
        for (index, lang) in LANGUAGES.iter().enumerate().skip(1) {
            let catalog = &catalogs()[index];
            for (one, other) in &keys {
                match (catalog.get(one.as_str()), other) {
                    (Some(Entry::Text(t)), None) => {
                        if holes(t) != holes(one) {
                            problems.push(format!("{}: placeholders differ in {one:?}", lang.code));
                        }
                    }
                    (Some(Entry::Plural(forms)), Some(other)) => {
                        let needed: Vec<&str> = (0..200).map(|n| category(lang.code, n)).collect();
                        for need in needed {
                            if !forms.contains_key(need) {
                                problems
                                    .push(format!("{}: plural {one:?} lacks `{need}`", lang.code));
                                break;
                            }
                        }
                        let english = {
                            let mut h = holes(one);
                            h.extend(holes(other));
                            h.sort();
                            h.dedup();
                            h
                        };
                        for f in forms.values() {
                            if holes(f).iter().any(|h| !english.contains(h)) {
                                problems.push(format!(
                                    "{}: unknown placeholder in plural {one:?}",
                                    lang.code
                                ));
                            }
                        }
                    }
                    _ => problems.push(format!("{}: missing {one:?}", lang.code)),
                }
            }
        }
        problems.sort();
        problems.dedup();
        assert!(
            problems.is_empty(),
            "{} problems, first ones:\n{}",
            problems.len(),
            problems
                .iter()
                .take(30)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
}
