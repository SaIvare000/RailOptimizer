//! Private, normalized cache of the public 12306 domestic station selector.
use crate::LiveError;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MIN_DOMESTIC_STATIONS: usize = 1_000;

#[derive(Debug, Serialize, Deserialize)]
pub struct StationName {
    pub code: String,
    pub name: String,
    pub pinyin: String,
    pub initials: String,
    pub city: String,
    pub aliases: Vec<String>,
}

pub fn read_station_cache(path: &Path) -> io::Result<Vec<StationName>> {
    let mut bytes = Vec::new();
    File::open(path)?
        .take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(io::Error::other("车站目录缓存过大"));
    }
    let entries = serde_json::from_slice::<Vec<_>>(&bytes)?;
    validate(&entries).map_err(io::Error::other)?;
    Ok(entries)
}

pub fn save_station_cache(path: &Path, entries: &[StationName]) -> io::Result<()> {
    validate(entries).map_err(io::Error::other)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let temp = path.with_extension(format!("{}.{nonce}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = (|| {
        serde_json::to_writer(&mut file, entries)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(crate) fn decode_station_catalog(bytes: &[u8]) -> Result<Vec<StationName>, LiveError> {
    let invalid = || LiveError::Protocol("车站目录格式异常");
    let body = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    // Extract the quoted data literal. No JavaScript is executed.
    let literal = body
        .trim_start_matches('\u{feff}')
        .trim()
        .strip_prefix("var ")
        .and_then(|body| body.split_once('='))
        .filter(|(name, _)| name.trim() == "station_names")
        .map(|(_, value)| value.trim().trim_end_matches(';').trim())
        .ok_or_else(invalid)?;
    let quote = literal
        .chars()
        .next()
        .filter(|ch| matches!(ch, '\'' | '"'))
        .ok_or_else(invalid)?;
    let payload = literal
        .strip_prefix(quote)
        .and_then(|s| s.strip_suffix(quote))
        .and_then(|s| s.strip_prefix('@'))
        .ok_or_else(invalid)?;
    let mut entries = Vec::new();
    for row in payload.split('@') {
        let fields: Vec<_> = row.split('|').collect();
        let [
            short,
            name,
            code,
            pinyin,
            initials,
            _,
            _,
            city,
            country,
            country_name,
            aliases,
        ] = fields.as_slice()
        else {
            return Err(invalid());
        };
        if !country.is_empty() || !country_name.is_empty() {
            continue;
        }
        let aliases = std::iter::once(*short)
            .chain(aliases.split('#'))
            .filter(|s| !s.is_empty() && s != pinyin && s != initials)
            .map(str::to_owned)
            .collect();
        entries.push(StationName {
            code: (*code).into(),
            name: (*name).into(),
            pinyin: (*pinyin).into(),
            initials: (*initials).into(),
            city: (*city).into(),
            aliases,
        });
    }
    validate(&entries)?;
    Ok(entries)
}

fn validate(entries: &[StationName]) -> Result<(), LiveError> {
    let clean = |s: &str| s.len() <= 128 && !s.chars().any(char::is_control);
    let mut codes = BTreeSet::new();
    if entries.len() < MIN_DOMESTIC_STATIONS
        || entries.iter().any(|e| {
            e.code.len() != 3
                || !e.code.bytes().all(|b| b.is_ascii_uppercase())
                || !codes.insert(&e.code)
                || e.name.is_empty()
                || ![&e.name, &e.city, &e.pinyin, &e.initials]
                    .into_iter()
                    .chain(&e.aliases)
                    .all(|s| clean(s))
        })
    {
        return Err(LiveError::Protocol("国内车站目录不完整或字段无效"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> String {
        let mut records = String::from(
            "var station_names ='@bjn|北京南|VNP|beijingnan|bjn|0|0357|北京|||@xgl|香港西九龙|XJA|hkwestkowloon|xgxjl|1|3201|香港|||xianggangxijiulong#hongkong@wxi|万象|YTM|wanxiang|wx|2|9206|万象|lao|老挝|vientiane",
        );
        for i in 0..1_000 {
            let code = format!(
                "{}{}{}",
                char::from(b'A' + (i / 676) as u8),
                char::from(b'A' + (i / 26 % 26) as u8),
                char::from(b'A' + (i % 26) as u8)
            );
            records.push_str(&format!("@ces|测试站{i}|{code}|ceshi|cs|{i}|9000|测试|||"));
        }
        records.push_str("';");
        records
    }

    #[test]
    fn keeps_domestic_stations_and_aliases_and_rejects_incomplete_updates() {
        let source = fixture();
        let entries = decode_station_catalog(source.as_bytes()).unwrap();
        assert_eq!(entries.len(), 1_002);
        assert_eq!(entries[1].name, "香港西九龙");
        assert!(entries[1].aliases.iter().any(|s| s == "xianggangxijiulong"));
        assert!(entries.iter().all(|entry| entry.code != "YTM"));
        assert!(
            decode_station_catalog("var station_names ='@bjn|北京南|VNP';".as_bytes()).is_err()
        );
        assert!(decode_station_catalog(&source.as_bytes()[..500]).is_err());
    }

    #[test]
    fn invalid_refresh_keeps_previous_disk_cache() {
        let folder =
            std::env::temp_dir().join(format!("railopt-stations-test-{}", std::process::id()));
        let file = folder.join("stations.json");
        let entries = decode_station_catalog(fixture().as_bytes()).unwrap();
        save_station_cache(&file, &entries).unwrap();
        assert!(save_station_cache(&file, &[]).is_err());
        assert_eq!(read_station_cache(&file).unwrap().len(), entries.len());
        save_station_cache(&file, &entries).unwrap();
        fs::remove_dir_all(folder).unwrap();
    }
}
