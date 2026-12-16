use railopt_core::Snapshot;
use railopt_provider::{STATIONS, StationName};
use std::path::PathBuf;

pub const SUGGESTION_LIMIT: usize = 6;

pub fn cache_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("RAILOPT_STATION_CACHE").filter(|s| !s.is_empty()) {
        return custom.into();
    }
    let root = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))
    };
    root.unwrap_or_else(std::env::temp_dir)
        .join("RailOpt/stations-v1.json")
}

pub fn fallback() -> Vec<StationName> {
    STATIONS
        .iter()
        .map(|(code, name, ..)| entry(code, name))
        .collect()
}

pub fn demo_entries(snapshot: &Snapshot) -> Vec<StationName> {
    snapshot
        .stations
        .iter()
        .map(|s| entry(&s.code, &s.name))
        .collect()
}

pub(crate) fn entry(code: &str, name: &str) -> StationName {
    StationName {
        code: code.into(),
        name: name.into(),
        city: String::new(),
        pinyin: String::new(),
        initials: String::new(),
        aliases: Vec::new(),
    }
}

pub fn canonical_matches<'a>(
    entries: &'a [StationName],
    input: &'a str,
) -> impl Iterator<Item = &'a StationName> {
    entries
        .iter()
        .filter(move |entry| entry.code.eq_ignore_ascii_case(input) || entry.name == input)
}

pub fn resolve(
    entries: &[StationName],
    input: &str,
    allow_unknown_code: bool,
) -> Result<String, String> {
    if input.is_empty() {
        return Err("车站不能为空。多个必经站之间只需一个逗号。".into());
    }
    if let Some((name, code)) = input
        .rsplit_once(" [")
        .and_then(|(name, code)| code.strip_suffix(']').map(|code| (name, code)))
    {
        if let Some(station) = entries
            .iter()
            .find(|e| e.code.eq_ignore_ascii_case(code) && e.name == name)
        {
            return Ok(station.code.clone());
        }
        return Err(format!(
            "车站选择 {input} 已变更，请重新补齐或仅填写电报码。"
        ));
    }
    let mut matches = canonical_matches(entries, input).peekable();
    if matches.peek().is_some() {
        return unique(input, matches);
    }
    let mut exact_pinyin = entries
        .iter()
        .filter(|e| e.pinyin.eq_ignore_ascii_case(input))
        .peekable();
    if exact_pinyin.peek().is_some() {
        return unique(input, exact_pinyin);
    }
    if allow_unknown_code && input.len() == 3 && input.bytes().all(|b| b.is_ascii_alphabetic()) {
        return Ok(input.to_ascii_uppercase());
    }
    Err(format!(
        "无法识别车站 {input}。请从联想选择，或使用三字母电报码。"
    ))
}

fn unique<'a>(
    input: &str,
    mut matches: impl Iterator<Item = &'a StationName>,
) -> Result<String, String> {
    let first = matches.next().expect("at least one match");
    if matches.next().is_some() {
        return Err(format!("车站 {input} 有重名，请用方向键选站或输入电报码。"));
    }
    Ok(first.code.clone())
}

pub fn suggest(entries: &[StationName], input: &str) -> Vec<usize> {
    if input.is_empty() || input.contains(['[', ']']) {
        return Vec::new();
    }
    let text = input.to_ascii_lowercase();
    let code = input.to_ascii_uppercase();
    let mut matches: Vec<_> = entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| {
            let exact_alias = e.aliases.iter().any(|s| s.eq_ignore_ascii_case(&text));
            let prefixed_alias = e.aliases.iter().any(|s| s.starts_with(&text));
            let tier = match () {
                _ if e.code == code || e.name == input => 0,
                _ if e.pinyin == text || e.initials == text || exact_alias => 1,
                _ if e.name.starts_with(input) || e.pinyin.starts_with(&text) => 2,
                _ if e.code.starts_with(&code)
                    || e.initials.starts_with(&text)
                    || prefixed_alias =>
                {
                    3
                }
                _ if e.name.contains(input)
                    || (!e.city.is_empty() && e.city.starts_with(input)) =>
                {
                    4
                }
                _ => return None,
            };
            Some((tier, i))
        })
        .collect();
    matches.sort_unstable();
    matches
        .into_iter()
        .take(SUGGESTION_LIMIT)
        .map(|(_, i)| i)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_code_and_name_rank_before_prefix_and_city_matches() {
        let mut entries = vec![
            entry("EES", "鄂尔多斯"),
            entry("BQK", "北京南"),
            entry("BJP", "北京"),
        ];
        entries[0].pinyin = "eerduosi".into();
        entries[0].initials = "eeds".into();
        assert_eq!(suggest(&entries, "北京"), [2, 1]);
        assert_eq!(suggest(&entries, "eeds"), [0]);
        assert_eq!(suggest(&entries, "eerdu"), [0]);
        assert_eq!(suggest(&entries, "ees"), [0]);
        assert_eq!(resolve(&entries, "eerduosi", false).unwrap(), "EES");
    }

    #[test]
    fn duplicate_names_require_a_code() {
        let entries = [entry("WUH", "武汉"), entry("WHN", "武汉")];
        assert!(resolve(&entries, "武汉", false).is_err());
        assert_eq!(resolve(&entries, "武汉 [WHN]", false).unwrap(), "WHN");
        assert!(resolve(&entries, "汉口 [WHN]", false).is_err());
    }
}
