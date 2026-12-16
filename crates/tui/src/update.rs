use railopt_data::gtfs::{Timetable, cache_path, load_installed};
use reqwest::Client;
use ring::digest::{Context, SHA256};
use serde_json::Value;
use std::{
    fs::File,
    io::Write,
    path::Path,
    sync::{
        Arc, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const API: &str = "https://api.github.com/repos/wensimehrp/chinese-railway-gtfs/releases/latest";
const RELEASES: &str = "https://github.com/wensimehrp/chinese-railway-gtfs/releases/download";
const PROXY: &str = "https://gh-proxy.org/";

#[cfg(windows)]
fn system_proxy() -> Option<reqwest::Proxy> {
    use std::ptr::null_mut;
    use windows_sys::{Win32::System::Registry::*, core::w};
    if ["HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"]
        .iter()
        .any(|key| std::env::var_os(key).is_some())
    {
        return None;
    }
    let settings = w!(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let mut enabled = 0u32;
    let mut server = [0u16; 2048];
    // SAFETY: NUL-terminated keys, typed registry values and byte counts matching
    // the two writable buffers. RegGetValueW retains no pointers.
    unsafe {
        if RegGetValueW(
            HKEY_CURRENT_USER,
            settings,
            w!("ProxyEnable"),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut enabled).cast(),
            &mut 4,
        ) != 0
            || enabled == 0
        {
            return None;
        }
        if RegGetValueW(
            HKEY_CURRENT_USER,
            settings,
            w!("ProxyServer"),
            RRF_RT_REG_SZ,
            null_mut(),
            server.as_mut_ptr().cast(),
            &mut (size_of_val(&server) as u32),
        ) != 0
        {
            return None;
        }
    }
    let value = String::from_utf16(&server[..server.iter().position(|&ch| ch == 0)?]).ok()?;
    let host = if value.contains('=') {
        value
            .split(';')
            .find_map(|s| s.trim().strip_prefix("https="))?
    } else {
        value.trim()
    };
    reqwest::Proxy::https(host).ok()
}

fn client() -> Result<Client, &'static str> {
    let builder = Client::builder()
        .user_agent("RailOptimizer")
        .https_only(true)
        .connect_timeout(Duration::from_secs(8))
        .read_timeout(Duration::from_secs(15));
    #[cfg(windows)]
    let builder = match system_proxy() {
        Some(proxy) => builder.proxy(proxy),
        None => builder,
    };
    builder.build().map_err(|_| "网络初始化失败")
}

struct Release {
    version: String,
    url: String,
    size: u64,
    digest: String,
}

fn release(data: &Value) -> Option<Release> {
    let tag = data["tag_name"].as_str()?;
    let (version, time) = tag.strip_prefix("gtfs-")?.split_once('-')?;
    if version.len() != 8
        || time.len() != 6
        || !version
            .bytes()
            .chain(time.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let asset = data["assets"]
        .as_array()?
        .iter()
        .find(|a| a["name"] == "output_gtfs.zip")?;
    let digest = asset["digest"].as_str()?.strip_prefix("sha256:")?;
    let size = asset["size"].as_u64()?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) || size == 0 {
        return None;
    }
    Some(Release {
        version: version.into(),
        url: format!("{RELEASES}/{tag}/output_gtfs.zip"),
        size,
        digest: digest.to_ascii_lowercase(),
    })
}

type Outcome = Result<Option<Timetable>, &'static str>;

pub struct Job {
    pub handle: JoinHandle<Outcome>,
    pub progress: Receiver<String>,
}

pub fn start(local: Arc<OnceLock<Timetable>>, install: bool) -> Job {
    let (tx, progress) = mpsc::channel();
    let handle = thread::spawn(move || {
        if local.get().is_none()
            && let Ok(table) = load_installed()
        {
            let _ = local.set(table);
        }
        let current = local.get().map_or("", |t| t.version.as_str());
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| "更新服务不可用")?
            .block_on(run(current, install, &cache_path(), &tx))
    });
    Job { handle, progress }
}

async fn run(current: &str, install: bool, path: &Path, tx: &Sender<String>) -> Outcome {
    let client = client()?;
    // Only GitHub can supply the expected digest. Never trust proxy metadata.
    let bytes = client
        .get(API)
        .timeout(Duration::from_secs(15))
        .send()
        .await
        .and_then(|r| r.error_for_status())
        .map_err(|_| "检查失败")?
        .bytes()
        .await
        .map_err(|_| "检查失败")?;
    let latest = serde_json::from_slice(&bytes)
        .ok()
        .as_ref()
        .and_then(release)
        .ok_or("缺少发布信息或校验值")?;
    if latest.version.as_str() <= current {
        let _ = tx.send("已是最新".into());
        return Ok(None);
    }
    if !install {
        let _ = tx.send(format!("新版 {}", latest.version));
        return Ok(None);
    }
    install_release(&client, &latest, path, tx, "")
        .await
        .map(Some)
}

async fn install_release(
    client: &Client,
    latest: &Release,
    path: &Path,
    tx: &Sender<String>,
    direct: &str,
) -> Result<Timetable, &'static str> {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let zip =
        std::env::temp_dir().join(format!("railoptimizer-{}-{nonce}.zip", std::process::id()));
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE);
    }
    let mut file = options.open(&zip).map_err(|_| "无法创建临时文件")?;
    let result = match download(client, latest, direct, &mut file, tx, "GitHub").await {
        Err(DownloadError::Network) => {
            use std::io::Seek;
            match file.set_len(0).and_then(|_| file.rewind()) {
                Ok(_) => download(client, latest, PROXY, &mut file, tx, "加速源").await,
                Err(_) => Err(DownloadError::Stop("临时文件写入失败")),
            }
        }
        result => result,
    }
    .map_err(|e| match e {
        DownloadError::Network => "下载失败",
        DownloadError::Stop(reason) => reason,
    });
    let table = result.and_then(|_| {
        let _ = tx.send("解析中".into());
        Timetable::import(&zip).map_err(|_| "解析失败")
    });
    drop(file);
    #[cfg(not(windows))]
    let _ = std::fs::remove_file(zip);
    let table = table?;
    if table.version != latest.version {
        return Err("版本不匹配");
    }
    table.save(path).map_err(|_| "保存失败")?;
    let _ = tx.send("已更新".into());
    Ok(table)
}

enum DownloadError {
    Network,
    Stop(&'static str),
}

async fn download(
    client: &Client,
    latest: &Release,
    prefix: &str,
    file: &mut File,
    tx: &Sender<String>,
    name: &str,
) -> Result<(), DownloadError> {
    use DownloadError::{Network, Stop};
    let _ = tx.send(format!("{name} 下载中"));
    let mut response = client
        .get(format!("{prefix}{}", latest.url))
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|_| Network)?;
    if matches!(response.status().as_u16(), 403 | 429) {
        return Err(Stop("访问受限，稍后重试"));
    }
    if !response.status().is_success() {
        return Err(Network);
    }
    let mut hash = Context::new(&SHA256);
    let mut received = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| Network)? {
        let previous = received * 100 / latest.size;
        received += chunk.len() as u64;
        if received > latest.size {
            return Err(Stop("文件大小异常"));
        }
        file.write_all(&chunk)
            .map_err(|_| Stop("临时文件写入失败"))?;
        hash.update(&chunk);
        let percent = received * 100 / latest.size;
        if percent != previous {
            let _ = tx.send(format!("{name} {percent}%"));
        }
    }
    if received != latest.size {
        return Err(Network);
    }
    use std::fmt::Write as _;
    let mut digest = String::with_capacity(64);
    for b in hash.finish().as_ref() {
        write!(&mut digest, "{b:02x}").unwrap();
    }
    if digest != latest.digest {
        return Err(Stop("SHA-256 不匹配"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn requires_official_zip_digest() {
        let mut data = serde_json::json!({"tag_name":"gtfs-20261215-092506",
            "assets":[{"name":"output_gtfs.zip","size":42}]});
        assert!(release(&data).is_none());
        data["assets"][0]["digest"] = format!("sha256:{}", "f".repeat(64)).into();
        assert_eq!(release(&data).unwrap().version, "20261215");
        data["tag_name"] = "../other".into();
        assert!(release(&data).is_none());
    }

    #[test]
    #[ignore = "forces direct failure and verifies the public proxy against GitHub"]
    fn live_gtfs_fallback() {
        let path = std::env::temp_dir().join(format!(
            "railoptimizer-fallback-{}.json",
            std::process::id()
        ));
        let (tx, rx) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            let client = client().unwrap();
            let bytes = client.get(API).send().await.unwrap().bytes().await.unwrap();
            let data: Value = serde_json::from_slice(&bytes).unwrap();
            let latest = release(&data).unwrap();
            let table = install_release(&client, &latest, &path, &tx, "invalid:")
                .await
                .unwrap();
            assert_eq!(table.version, latest.version);
            assert!(rx.try_iter().any(|s| s == "加速源 100%"));
            // Exercise a bad digest with a smaller asset from the same release.
            let lines = data["assets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["name"] == "lines.json")
                .unwrap();
            let bad = Release {
                version: latest.version.clone(),
                url: latest.url.replace("output_gtfs.zip", "lines.json"),
                size: lines["size"].as_u64().unwrap(),
                digest: "0".repeat(64),
            };
            let before = fs::read(&path).unwrap();
            assert!(matches!(
                install_release(&client, &bad, &path, &tx, "").await,
                Err("SHA-256 不匹配")
            ));
            assert_eq!(before, fs::read(&path).unwrap());
            fs::remove_file(path).unwrap();
        });
    }

    #[test]
    #[ignore = "downloads the latest community timetable into a test cache"]
    fn live_gtfs_update() {
        let path =
            std::env::temp_dir().join(format!("railoptimizer-test-{}.json", std::process::id()));
        let (tx, rx) = mpsc::channel();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(run("20261124", true, &path, &tx));
        for message in rx.try_iter() {
            eprintln!("{message}");
        }
        let table = result.unwrap().unwrap();
        assert_eq!(Timetable::read(&path).unwrap().version, table.version);
        eprintln!(
            "{} {} {}",
            table.version,
            table.stations.len(),
            table.train_count()
        );
        fs::remove_file(path).unwrap();
    }
}
