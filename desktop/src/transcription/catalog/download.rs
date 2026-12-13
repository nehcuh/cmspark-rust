//! Installer for manifest-pinned GGML and ONNX artifacts. Never accepts
//! an endpoint, bearer, destination or expected digest from the network peer.
use super::*;
use crate::{
    store::migrate::weight,
    transport::{self, TlsTarget},
};
use http_body_util::{BodyExt, Full};
use hyper::{Request, Uri, body::Bytes, header};
use serde_json::Value;
use std::{
    io::Write,
    sync::atomic::AtomicU64,
    time::{Duration, Instant},
};

const UNEXPECTED: &str = "下载源、文件长度或 SHA-256 与内置清单不符，未安装。";
const NETWORK: &str = "无法从已核准的 HTTPS 地址取得权重，未安装。";
const CANCELLED: &str = "下载已停止，未安装。";
const MAX_BYTES: usize = 2 * 1024 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct Artifact {
    pub id: &'static str,
    name: String,
    url: String,
    pub digest: String,
    pub size: usize,
    #[cfg(test)]
    fixture: Option<transport::fixture::Peer>,
}
pub(crate) fn manifest(id: &str) -> Option<Artifact> {
    if id == speaker::ID {
        let manifest: Value = serde_json::from_str(speaker::MANIFEST).ok()?;
        let files = manifest["models"][id]["files"].as_array()?;
        let [file] = files.as_slice() else {
            return None;
        };
        let url = format!(
            "https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/{id}.onnx"
        );
        if manifest["schemaVersion"] != 1
            || file["name"] != speaker::NAME
            || file["sha256"] != speaker::SHA256
            || file["size"] != speaker::SIZE
            || file["url"] != url
        {
            return None;
        }
        return Some(Artifact {
            id: speaker::ID,
            name: speaker::NAME.into(),
            url,
            digest: speaker::SHA256.into(),
            size: speaker::SIZE,
            #[cfg(test)]
            fixture: None,
        });
    }
    let id = MODEL_IDS.into_iter().find(|v| *v == id)?;
    let manifest: Value = serde_json::from_str(super::super::recognizer::MANIFEST).ok()?;
    let file = &manifest["models"][id]["files"][0];
    let name = file["name"].as_str()?;
    let url = file["url"].as_str()?;
    let digest = file["sha256"].as_str()?;
    let size = file["size"].as_u64()?;
    if name != format!("ggml-{id}.bin")
        || url != format!("https://huggingface.co/ggerganov/whisper.cpp/resolve/main/{name}")
        || !(1..=MAX_BYTES as u64).contains(&size)
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return None;
    }
    Some(Artifact {
        id,
        name: name.into(),
        url: url.into(),
        digest: digest.into(),
        size: size as usize,
        #[cfg(test)]
        fixture: None,
    })
}
fn destination(url: &str, speaker: bool) -> Result<(String, String)> {
    if url.len() > 12288 || url.contains(['\\', '#']) || !url.is_ascii() {
        return Err(UNEXPECTED.into());
    }
    let uri: Uri = url.parse().map_err(|_| UNEXPECTED)?;
    let host = uri.authority().ok_or(UNEXPECTED)?.as_str();
    if uri.scheme_str() != Some("https")
        || if speaker {
            !matches!(host, "github.com" | "release-assets.githubusercontent.com")
        } else {
            !matches!(
                host,
                "huggingface.co"
                    | "cas-bridge.xethub.hf.co"
                    | "cdn-lfs.hf.co"
                    | "cdn-lfs-us-1.hf.co"
                    | "cdn-lfs-eu-1.hf.co"
                    | "cdn-lfs.huggingface.co"
            )
        }
    {
        return Err(UNEXPECTED.into());
    }
    let path = uri.path_and_query().ok_or(UNEXPECTED)?.as_str();
    if !path.starts_with('/') || path.starts_with("//") {
        return Err(UNEXPECTED.into());
    }
    Ok((host.into(), path.into()))
}
pub(crate) struct Downloaded {
    weight: Verified,
    staged: Option<weight::Staged>,
}
impl Downloaded {
    pub(crate) fn save(self, db: &Store, catalog: &mut Catalog) -> Result<()> {
        // #884. A download must not replace the current recognition engine.
        catalog.register(db, self.weight, false)?;
        if let Some(s) = self.staged {
            s.retain()
        }
        Ok(())
    }
}
impl Artifact {
    pub(crate) fn fetch(
        &self,
        db: &Store,
        stop: &AtomicBool,
        received: &AtomicU64,
    ) -> Result<Downloaded> {
        check(stop)?;
        let path = db.weight_path(&self.name)?;
        match path.symlink_metadata() {
            Ok(_) => {
                return Ok(Downloaded {
                    weight: if self.id == speaker::ID {
                        speaker::verify(&path, stop)?
                    } else {
                        verify(&path, stop)?
                    },
                    staged: None,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(UNEXPECTED.into()),
        }
        let staged = db.install_weight(&self.name, stop, |dst| self.stream(dst, stop, received))?;
        check(stop)?;
        // Verify the actual private file after fsync and no-clobber publish.
        // The rollback guard still owns this inode until UI confirmation.
        #[cfg(windows)]
        let open = || crate::library::directory::read_own_archive(&path).map_err(|_| UNEXPECTED);
        #[cfg(unix)]
        let open = || crate::library::directory::selected(&path, true).map_err(|_| UNEXPECTED);
        let mut file = open()?;
        checked_bytes(&mut file, self.size, &self.digest, stop)?;
        if !same(&file, &open()?) {
            return Err(UNEXPECTED.into());
        }
        Ok(Downloaded {
            weight: Verified(path),
            staged: Some(staged),
        })
    }
    fn stream(&self, dst: &mut File, stop: &AtomicBool, received: &AtomicU64) -> Result<()> {
        let start = Instant::now();
        let active = || {
            if stop.load(Ordering::Acquire) {
                Err(CANCELLED.to_owned())
            } else if start.elapsed() > Duration::from_secs(3600) {
                Err(NETWORK.to_owned())
            } else {
                Ok(())
            }
        };
        transport::run(active, async {
            let mut url = self.url.clone();
            for _ in 0..=4 {
                active()?;
                let (host, path) = destination(&url, self.id == speaker::ID)?;
                if self.id == speaker::ID
                    && ((host == "github.com" && url != self.url)
                        || (host == "release-assets.githubusercontent.com"
                            && !path.starts_with("/github-production-release-asset/")))
                {
                    return Err(UNEXPECTED.into());
                }
                let tls = TlsTarget::new(host.clone(), 443);
                #[cfg(test)]
                let tls = {
                    let mut t = tls;
                    t.fixture = self.fixture.clone();
                    t
                };
                let req = Request::get(path)
                    .header(header::HOST, &host)
                    .header(header::CONNECTION, "close")
                    .header(header::ACCEPT_ENCODING, "identity")
                    .header(header::USER_AGENT, "CMspark-Whisper")
                    .body(Full::new(Bytes::new()))
                    .map_err(|_| NETWORK)?;
                let reply = tokio::time::timeout(Duration::from_secs(35), async {
                    transport::exchange(tls.connect().await?, req, active).await
                })
                .await
                .map_err(|_| NETWORK)?
                .map_err(|_| NETWORK)?;
                if matches!(reply.status().as_u16(), 301 | 302 | 303 | 307 | 308) {
                    let next = reply
                        .headers()
                        .get(header::LOCATION)
                        .and_then(|s| s.to_str().ok())
                        .ok_or(UNEXPECTED)?;
                    url = if next.starts_with('/') && !next.starts_with("//") {
                        format!("https://{host}{next}")
                    } else {
                        next.into()
                    };
                    continue;
                }
                if reply.status().as_u16() != 200
                    || reply.headers().contains_key(header::CONTENT_RANGE)
                    || reply
                        .headers()
                        .get(header::CONTENT_ENCODING)
                        .is_some_and(|v| v != "identity")
                    || reply
                        .headers()
                        .get(header::CONTENT_LENGTH)
                        .is_some_and(|v| {
                            v.to_str().ok().and_then(|s| s.parse::<usize>().ok()) != Some(self.size)
                        })
                {
                    return Err(UNEXPECTED.into());
                }
                let mut body = reply.into_body();
                let mut digest = Context::new(&SHA256);
                let mut count = 0usize;
                loop {
                    active()?;
                    let Some(frame) = tokio::time::timeout(Duration::from_secs(30), body.frame())
                        .await
                        .map_err(|_| NETWORK)?
                    else {
                        break;
                    };
                    let chunk = frame
                        .map_err(|_| NETWORK)?
                        .into_data()
                        .map_err(|_| UNEXPECTED)?;
                    count = count
                        .checked_add(chunk.len())
                        .filter(|v| *v <= self.size)
                        .ok_or(UNEXPECTED)?;
                    digest.update(&chunk);
                    dst.write_all(&chunk)
                        .map_err(|_| "无法写入本机权重，请检查可用空间。")?;
                    received.store(count as u64, Ordering::Relaxed);
                }
                if count != self.size || hex::encode(digest.finish()) != self.digest {
                    return Err(UNEXPECTED.into());
                }
                return active();
            }
            Err(UNEXPECTED.into())
        })
    }
}

pub(crate) struct Proposal {
    pub token: uuid::Uuid,
    pub created: Instant,
    pub owner: Option<u64>,
    pub model: Artifact,
    pub remove: bool,
}
pub(crate) struct Transfer {
    pub model: Artifact,
    pub owner: Option<u64>,
    pub bytes: Arc<AtomicU64>,
    pub shown: u64,
}
impl Transfer {
    pub(crate) fn received(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
    pub(crate) fn percent(&self) -> u64 {
        100 * self.received() / self.model.size as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::fixture;
    use std::io::Read;
    const PAYLOAD: &[u8] = b"synthetic fixture only; never passed into GGML";
    fn request(s: &mut fixture::Server) -> String {
        let mut bytes = vec![];
        while !bytes.ends_with(b"\r\n\r\n") {
            let mut b = [0; 128];
            let n = s.read(&mut b).unwrap();
            assert!(n > 0 && bytes.len() < 4096);
            bytes.extend_from_slice(&b[..n]);
        }
        let text = String::from_utf8(bytes).unwrap().to_lowercase();
        assert!(text.starts_with("get /") && text.contains("host: huggingface.co"));
        assert!(!text.contains("authorization:") && !text.contains("cookie:"));
        text
    }
    fn fixture_artifact(endpoint: fixture::Peer) -> Artifact {
        let mut a = manifest("small").unwrap();
        a.size = PAYLOAD.len();
        a.digest = hex::encode(ring::digest::digest(&SHA256, PAYLOAD));
        a.fixture = Some(endpoint);
        a
    }
    fn reply(s: &mut fixture::Server, body: &[u8]) {
        write!(
            s,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .unwrap();
        s.write_all(body).unwrap();
        s.flush().unwrap()
    }
    #[test]
    fn redirect_policy_never_accepts_unknown_hosts_or_plain_http() {
        for id in MODEL_IDS {
            let a = manifest(id).unwrap();
            assert!(destination(&a.url, false).is_ok())
        }
        assert!(manifest("private").is_none());
        assert!(destination("https://cas-bridge.xethub.hf.co/weights?foo=bar", false).is_ok());
        for value in [
            "http://huggingface.co/a",
            "https://huggingface.co@evil.invalid/path",
            "https://huggingface.co:9000/path",
            "https://huggingface.co//evil.invalid",
            "https://127.0.0.1:1111/file",
            "https://drive.invalid/file",
            "https://huggingface.co/file#forged",
            "//huggingface.co/file",
        ] {
            assert!(destination(value, false).is_err())
        }
    }
    #[test]
    fn onnx_can_use_only_its_pinned_manifest_and_separate_github_transport() {
        let model = manifest(speaker::ID).unwrap();
        assert_eq!(model.size, speaker::SIZE);
        assert_eq!(model.digest, speaker::SHA256);
        assert!(destination(&model.url, true).is_ok());
        assert!(destination(&model.url, false).is_err());
        let release =
            "https://release-assets.githubusercontent.com/github-production-release-asset/abc";
        assert!(destination(release, true).is_ok());
        assert!(destination(release, false).is_err());
        for url in [
            "https://github.com@evil.invalid/onnx",
            "https://github.com.invalid/mirror",
            "https://huggingface.co/fixture",
            "https://github.com:443/fixture",
            "https://release-assets.githubusercontent.com.invalid/fixture",
            "http://github.com/data",
        ] {
            assert!(destination(url, true).is_err());
        }
    }

    #[test]
    #[ignore = "requires the explicitly supplied official 3D-Speaker model"]
    fn loopback_install_authenticates_real_onnx_and_never_overwrites_an_existing_file() {
        let path = std::env::var_os("CMSPARK_TEST_SPEAKER_ONNX").unwrap();
        let body = std::fs::read(path).unwrap();
        assert_eq!(body.len(), speaker::SIZE);
        let tmp = crate::store::private_test_dir();
        let db = Store::open(tmp.path()).unwrap();
        let stop = AtomicBool::default();
        let (endpoint, server) = fixture::tls_sequence("github.com", 1, move |_, mut stream| {
            let mut buf = Vec::new();
            while !buf.ends_with(b"\r\n\r\n") {
                let mut part = [0; 512];
                let size = stream.read(&mut part).unwrap();
                assert!(size > 0 && buf.len() < 4096);
                buf.extend_from_slice(&part[..size]);
            }
            let request = String::from_utf8(buf).unwrap().to_lowercase();
            assert!(request.starts_with(
                "get /k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/"
            ));
            assert!(request.contains("host: github.com"));
            assert!(!request.contains("authorization:") && !request.contains("cookie:"));
            reply(&mut stream, &body);
        });
        let mut model = manifest(speaker::ID).unwrap();
        model.fixture = Some(endpoint);
        let bytes = AtomicU64::default();
        let downloaded = model.fetch(&db, &stop, &bytes).unwrap();
        server.join().unwrap();
        assert_eq!(bytes.load(Ordering::Relaxed), speaker::SIZE as u64);
        let mut state = Catalog::default();
        downloaded.save(&db, &mut state).unwrap();
        let path = state.speaker_path().unwrap();
        assert!(state.selected().is_none() && state.entries().next().is_none());
        state.select(&db, speaker::ID, true).unwrap();
        let copy = model.fetch(&db, &stop, &AtomicU64::default()).unwrap();
        drop(copy);
        assert!(speaker::read(&path, &stop).is_ok());
        std::fs::write(&path, b"changed").unwrap();
        assert!(model.fetch(&db, &stop, &AtomicU64::default()).is_err());
        assert_eq!(std::fs::read(path).unwrap(), b"changed");
    }

    #[test]
    fn synthetic_tls_install_verifies_before_publication_and_preserves_existing_files() {
        let tmp = crate::store::private_test_dir();
        let store = Store::open(tmp.path()).unwrap();
        let (endpoint, server) = fixture::tls_sequence("huggingface.co", 2, |i, mut s| {
            let header = request(&mut s);
            if i == 0 {
                assert!(header.contains("ggml-small.bin"));
                write!(s,"HTTP/1.1 302 Found\r\nLocation: /fixture?opaque=yes\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
                s.flush().unwrap();
            } else {
                assert!(header.starts_with("get /fixture?opaque=yes "));
                reply(&mut s, PAYLOAD)
            }
        });
        let artifact = fixture_artifact(endpoint);
        let stop = AtomicBool::default();
        let received = AtomicU64::default();
        let downloaded = artifact.fetch(&store, &stop, &received).unwrap();
        server.join().unwrap();
        assert_eq!(received.load(Ordering::Relaxed) as usize, PAYLOAD.len());
        let mut catalog = Catalog::default();
        downloaded.save(&store, &mut catalog).unwrap();
        assert!(catalog.selected().is_none());
        catalog.select(&store, "small", false).unwrap();
        let path = catalog.selected().unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), PAYLOAD);
        assert!(artifact.fetch(&store, &stop, &received).is_err());
        catalog.select(&store, "small", true).unwrap();
        assert_eq!(std::fs::read(path).unwrap(), PAYLOAD);
    }
    #[test]
    fn wrong_hash_unconfirmed_staged_bytes_and_cancel_leave_no_model() {
        for case in ["hash", "length", "revoke", "cancel"] {
            let tmp = crate::store::private_test_dir();
            let db = Store::open(tmp.path()).unwrap();
            let stop = Arc::<AtomicBool>::default();
            let signal = stop.clone();
            let (endpoint, server) = fixture::tls("huggingface.co", move |mut s| {
                request(&mut s);
                if case == "cancel" {
                    write!(
                        s,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\npartial",
                        PAYLOAD.len()
                    )
                    .unwrap();
                    s.flush().unwrap();
                    signal.store(true, Ordering::Release);
                } else if case == "length" {
                    reply(&mut s, b"short")
                } else if case == "hash" {
                    reply(&mut s, &vec![b'!'; PAYLOAD.len()])
                } else {
                    reply(&mut s, PAYLOAD)
                }
            });
            let artifact = fixture_artifact(endpoint);
            let result = artifact.fetch(&db, &stop, &AtomicU64::default());
            assert_eq!(result.is_ok(), case == "revoke");
            drop(result);
            server.join().unwrap();
            assert_eq!(
                std::fs::read_dir(db.directory().unwrap().join("SpeechModels"))
                    .unwrap()
                    .count(),
                0
            );
        }
    }
}
