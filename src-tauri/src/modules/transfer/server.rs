use std::collections::{BTreeMap, HashSet};
use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, DefaultBodyLimit, Path as RoutePath, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use rand::rngs::OsRng;
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{Mutex as AsyncMutex, Semaphore};
use tokio_util::sync::CancellationToken;

const QR_LIFETIME: Duration = Duration::from_secs(300);
const CHUNK_SIZE: usize = 8 * 1024 * 1024;
const READ_SIZE: usize = 256 * 1024;
const MAX_TRANSFERS: usize = 1024;
const MAX_PAIR_REQUESTS: usize = 8;
const COOKIE_NAME: &str = "litekit_transfer";
const PAGE: &str = include_str!("mobile/index.html");
const MOBILE_JS: &str = include_str!("mobile/mobile.js");
const MOBILE_CSS: &str = include_str!("mobile/mobile.css");
const HASH_WORKER: &str = include_str!("mobile/hash-worker.js");
const HASH_WASM: &str = concat!(
    "/*\n",
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../node_modules/hash-wasm/LICENSE"
    )),
    "\n*/\n",
    include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../node_modules/hash-wasm/dist/sha256.umd.min.js"
    )),
);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Adapter {
    pub name: String,
    pub ip: Ipv4Addr,
    pub prefix_mask: Ipv4Addr,
    pub index: Option<u32>,
    pub kind: AdapterKind,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum AdapterKind {
    Wifi,
    Ethernet,
    Other,
}

#[cfg(windows)]
fn adapter_kind(index: u32) -> AdapterKind {
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetIfEntry2Ex, MibIfEntryNormalWithoutStatistics, IF_TYPE_ETHERNET_CSMACD,
        IF_TYPE_IEEE80211, MIB_IF_ROW2,
    };

    // 接口索引用于查询同一块网卡，零值的 LUID 让系统按索引查找。
    let mut row: MIB_IF_ROW2 = unsafe { std::mem::zeroed() };
    row.InterfaceIndex = index;
    let result = unsafe { GetIfEntry2Ex(MibIfEntryNormalWithoutStatistics, &mut row) };
    // HardwareInterface 是接口状态字段的最低位。
    let is_hardware = row.InterfaceAndOperStatusFlags._bitfield & 1 != 0;
    match (result, is_hardware, row.Type) {
        (0, true, IF_TYPE_IEEE80211) => AdapterKind::Wifi,
        (0, true, IF_TYPE_ETHERNET_CSMACD) => AdapterKind::Ethernet,
        _ => AdapterKind::Other,
    }
}

#[cfg(not(windows))]
fn adapter_kind(_: u32) -> AdapterKind {
    AdapterKind::Other
}

pub fn adapters() -> Result<Vec<Adapter>, String> {
    let mut result: Vec<_> = if_addrs::get_if_addrs()
        .map_err(|e| format!("读取网卡失败：{e}"))?
        .into_iter()
        .filter(|interface| interface.is_oper_up() && !interface.is_loopback())
        .filter_map(|interface| match interface.addr {
            if_addrs::IfAddr::V4(address)
                if !address.ip.is_unspecified()
                    && !address.ip.is_multicast()
                    && !address.netmask.is_unspecified() =>
            {
                Some(Adapter {
                    name: interface.name,
                    ip: address.ip,
                    prefix_mask: address.netmask,
                    index: interface.index,
                    kind: if address.ip.is_link_local() {
                        AdapterKind::Other
                    } else {
                        interface.index.map_or(AdapterKind::Other, adapter_kind)
                    },
                })
            }
            _ => None,
        })
        .collect();
    result.sort_by(|a, b| {
        (a.kind, !a.ip.is_private(), &a.name, a.ip).cmp(&(
            b.kind,
            !b.ip.is_private(),
            &b.name,
            b.ip,
        ))
    });
    let mut seen = HashSet::new();
    result.retain(|adapter| seen.insert(adapter.ip));
    Ok(result)
}

pub struct Session {
    address: SocketAddr,
    mask: Ipv4Addr,
    receive_dir: PathBuf,
    stop: CancellationToken,
    pair: Mutex<Pairing>,
    transfers: Mutex<BTreeMap<String, Arc<Transfer>>>,
    uploads: Arc<Semaphore>,
    hashes: Semaphore,
}

struct Pairing {
    secret: String,
    expires: Instant,
    pending: Vec<PairRequest>,
    approved: Option<PairRequest>,
}

#[derive(Clone)]
struct PairRequest {
    id: String,
    code: String,
    ip: Ipv4Addr,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingPair {
    id: String,
    code: String,
    ip: Ipv4Addr,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    adapter_ip: std::net::IpAddr,
    url: Option<String>,
    expires_in: u64,
    pairs: Vec<PendingPair>,
    connected: Option<Ipv4Addr>,
    transfers: Vec<TransferView>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TransferView {
    id: String,
    name: String,
    size: u64,
    done: u64,
    sha256: Option<String>,
    direction: Direction,
    phase: Phase,
    error: Option<String>,
}

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Direction {
    Upload,
    Download,
}

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Preparing,
    Ready,
    Running,
    Complete,
    Failed,
    Cancelled,
}

struct Transfer {
    view: Mutex<TransferView>,
    file: FileKind,
    stop: CancellationToken,
}

enum FileKind {
    Upload(AsyncMutex<Option<Upload>>),
    Download {
        path: PathBuf,
        // 在 Windows 上用只共享读取的句柄固定用户选中的文件。
        lock: Mutex<Option<std::fs::File>>,
        ranges: Mutex<Vec<(u64, u64)>>,
    },
}

struct Upload {
    file: File,
    path: tempfile::TempPath,
    hash: Sha256,
    offset: u64,
}

impl Session {
    pub async fn start(adapter: Adapter, receive_dir: PathBuf) -> Result<Arc<Self>, String> {
        Self::listen(adapter.ip, adapter.prefix_mask, receive_dir).await
    }

    async fn listen(
        ip: Ipv4Addr,
        mask: Ipv4Addr,
        receive_dir: PathBuf,
    ) -> Result<Arc<Self>, String> {
        tokio::fs::create_dir_all(&receive_dir)
            .await
            .map_err(|e| format!("无法创建接收目录：{e}"))?;
        let listener = TcpListener::bind(SocketAddrV4::new(ip, 0))
            .await
            .map_err(|e| format!("无法在 {ip} 开启互传，请检查网卡是否已连接：{e}"))?;
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let session = Arc::new(Self {
            address,
            mask,
            receive_dir,
            stop: CancellationToken::new(),
            pair: Mutex::new(Pairing {
                secret: random_token(),
                expires: Instant::now() + QR_LIFETIME,
                pending: Vec::new(),
                approved: None,
            }),
            transfers: Mutex::new(BTreeMap::new()),
            uploads: Arc::new(Semaphore::new(2)),
            hashes: Semaphore::new(2),
        });
        let stop = session.stop.clone();
        let router = router(session.clone());
        tauri::async_runtime::spawn(async move {
            let result = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(stop.clone().cancelled_owned())
            .await;
            if let Err(error) = result {
                tracing::warn!("文件互传服务停止：{error}");
            }
            stop.cancel();
        });
        Ok(session)
    }

    pub fn close(&self) {
        self.stop.cancel();
        self.transfers.lock().unwrap().clear();
    }

    pub fn stopped(&self) -> bool {
        self.stop.is_cancelled()
    }

    pub fn ip(&self) -> std::net::IpAddr {
        self.address.ip()
    }

    pub fn snapshot(&self) -> Snapshot {
        let pair = self.pair.lock().unwrap();
        let usable = pair.approved.is_none() && Instant::now() < pair.expires;
        Snapshot {
            adapter_ip: self.address.ip(),
            url: usable.then(|| format!("http://{}/#{}", self.address, pair.secret)),
            expires_in: pair
                .expires
                .saturating_duration_since(Instant::now())
                .as_secs(),
            pairs: if usable {
                pair.pending
                    .iter()
                    .map(|request| PendingPair {
                        id: request.id.clone(),
                        code: request.code.clone(),
                        ip: request.ip,
                    })
                    .collect()
            } else {
                Vec::new()
            },
            connected: pair.approved.as_ref().map(|device| device.ip),
            transfers: self.views(),
        }
    }

    pub fn refresh_code(&self) -> Result<(), String> {
        let mut pair = self.pair.lock().unwrap();
        if pair.approved.is_some() {
            return Err("请先结束当前连接，再配对新设备".into());
        }
        pair.secret = random_token();
        pair.expires = Instant::now() + QR_LIFETIME;
        pair.pending.clear();
        Ok(())
    }

    pub fn decide(&self, id: &str, accept: bool) -> Result<(), String> {
        let mut pair = self.pair.lock().unwrap();
        if pair.approved.is_some() || Instant::now() >= pair.expires {
            return Err("配对请求已失效，请重新扫码".into());
        }
        let index = pair
            .pending
            .iter()
            .position(|entry| entry.id == id)
            .ok_or("配对请求已失效")?;
        let request = pair.pending.remove(index);
        if accept {
            pair.approved = Some(request);
            pair.pending.clear();
        }
        Ok(())
    }

    fn views(&self) -> Vec<TransferView> {
        self.transfers
            .lock()
            .unwrap()
            .values()
            .map(|job| job.view.lock().unwrap().clone())
            .collect()
    }

    fn insert_transfer(&self, transfer: Arc<Transfer>) -> Result<(), ApiError> {
        let id = transfer.view.lock().unwrap().id.clone();
        let mut transfers = self.transfers.lock().unwrap();
        if self.stopped() {
            return Err(ApiError::new(StatusCode::GONE, "互传会话已结束"));
        }
        if transfers.len() >= MAX_TRANSFERS {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "文件数量已达本次会话上限",
            ));
        }
        transfers.insert(id, transfer);
        Ok(())
    }

    fn transfer(&self, id: &str) -> Result<Arc<Transfer>, ApiError> {
        self.transfers
            .lock()
            .unwrap()
            .get(id)
            .cloned()
            .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "找不到这个文件"))
    }

    fn require_peer(&self, ip: Ipv4Addr, headers: &HeaderMap) -> Result<(), ApiError> {
        if !self.stopped()
            && self
                .pair
                .lock()
                .unwrap()
                .approved
                .as_ref()
                .is_some_and(|peer| peer.ip == ip && cookie(headers) == Some(peer.id.as_str()))
        {
            Ok(())
        } else {
            Err(ApiError::new(
                StatusCode::FORBIDDEN,
                "请先扫码并在电脑上确认配对",
            ))
        }
    }

    pub async fn cancel(&self, id: &str, only_upload: bool) -> Result<(), String> {
        let transfer = self.transfer(id).map_err(|e| e.message)?;
        if only_upload && transfer.view.lock().unwrap().direction != Direction::Upload {
            return Err("只能取消自己发起的上传".into());
        }
        transfer.stop.cancel();
        match &transfer.file {
            FileKind::Upload(upload) => {
                let mut upload = upload.lock().await;
                let mut view = transfer.view.lock().unwrap();
                if matches!(view.phase, Phase::Ready | Phase::Running | Phase::Preparing) {
                    upload.take();
                    view.phase = Phase::Cancelled;
                }
            }
            FileKind::Download { lock, .. } => {
                lock.lock().unwrap().take();
                self.transfers.lock().unwrap().remove(id);
            }
        }
        Ok(())
    }

    pub async fn add_files(self: &Arc<Self>, paths: Vec<PathBuf>) -> Result<(), String> {
        let mut failures = Vec::new();
        for path in paths {
            match self.add_file(path).await {
                Ok(()) => {}
                Err(error) => failures.push(error),
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(failures.join("\n"))
        }
    }

    async fn add_file(self: &Arc<Self>, path: PathBuf) -> Result<(), String> {
        let name = path
            .file_name()
            .and_then(|part| part.to_str())
            .ok_or("无法读取文件名")?
            .to_owned();
        let path = tokio::fs::canonicalize(&path)
            .await
            .map_err(|e| format!("{name}：{e}"))?;
        let shown_name = name.clone();
        let (file, size) = tokio::task::spawn_blocking({
            let path = path.clone();
            move || {
                let mut options = std::fs::OpenOptions::new();
                options.read(true);
                #[cfg(windows)]
                {
                    use std::os::windows::fs::OpenOptionsExt;
                    options.share_mode(1);
                }
                let file = options.open(path)?;
                let meta = file.metadata()?;
                if !meta.is_file() {
                    return Err(io::Error::other("请选择文件"));
                }
                Ok::<_, io::Error>((file, meta.len()))
            }
        })
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{shown_name}：{e}"))?;

        let transfer = Arc::new(Transfer {
            view: Mutex::new(TransferView {
                id: random_token(),
                name,
                size,
                done: 0,
                sha256: None,
                direction: Direction::Download,
                phase: Phase::Preparing,
                error: None,
            }),
            file: FileKind::Download {
                path: path.clone(),
                lock: Mutex::new(Some(file)),
                ranges: Mutex::new(Vec::new()),
            },
            stop: self.stop.child_token(),
        });
        self.insert_transfer(transfer.clone())
            .map_err(|e| e.message)?;
        let session = self.clone();
        tokio::spawn(async move {
            let hash = async {
                let _permit = session.hashes.acquire().await.map_err(io::Error::other)?;
                let mut file = File::open(path).await?;
                let mut buffer = vec![0; READ_SIZE];
                let mut hash = Sha256::new();
                loop {
                    let length = file.read(&mut buffer).await?;
                    if length == 0 {
                        break;
                    }
                    hash.update(&buffer[..length]);
                }
                Ok::<_, io::Error>(hex::encode(hash.finalize()))
            };
            let result = tokio::select! {
                biased;
                _ = transfer.stop.cancelled() => return,
                value = hash => value,
            };
            let mut view = transfer.view.lock().unwrap();
            match result {
                Ok(hash) => {
                    view.sha256 = Some(hash);
                    view.phase = Phase::Ready;
                }
                Err(error) => {
                    view.phase = Phase::Failed;
                    view.error = Some(format!("读取文件失败：{error}"));
                }
            }
        });
        Ok(())
    }
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl ApiError {
    fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    fn disk(error: io::Error) -> Self {
        tracing::warn!("文件互传写入失败：{}", error.kind());
        Self::new(
            StatusCode::INSUFFICIENT_STORAGE,
            "写入失败，请检查电脑剩余空间和接收目录权限",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, self.message).into_response()
    }
}

fn random_token() -> String {
    let mut bytes = [0; 24];
    OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(name, token)| (name == COOKIE_NAME).then_some(token))
}

fn router(session: Arc<Session>) -> Router {
    Router::new()
        .route(
            "/",
            get(|| async { ([("content-type", "text/html; charset=utf-8")], PAGE) }),
        )
        .route(
            "/mobile.css",
            get(|| async { ([("content-type", "text/css; charset=utf-8")], MOBILE_CSS) }),
        )
        .route("/mobile.js", get(|| async { javascript(MOBILE_JS) }))
        .route("/hash-worker.js", get(|| async { javascript(HASH_WORKER) }))
        .route("/sha256.js", get(|| async { javascript(HASH_WASM) }))
        .route("/api/pair", post(pair_request))
        .route("/api/state", get(phone_state))
        .route("/api/uploads", post(begin_upload))
        .route(
            "/api/uploads/{id}",
            post(finish_upload).delete(cancel_upload),
        )
        .route("/api/uploads/{id}/chunks", put(upload_chunk))
        .route("/download/{id}", get(download))
        .layer(DefaultBodyLimit::max(16 * 1024))
        .layer(middleware::from_fn_with_state(session.clone(), local_only))
        .with_state(session)
}

fn javascript(source: &'static str) -> impl IntoResponse {
    ([("content-type", "text/javascript; charset=utf-8")], source)
}

async fn local_only(State(session): State<Arc<Session>>, request: Request, next: Next) -> Response {
    if session.stopped() {
        return (StatusCode::GONE, "互传会话已结束").into_response();
    }
    let host = session.address.to_string();
    let origin = format!("http://{host}");
    let headers = request.headers();
    let allowed_peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|peer| match (peer.0, session.address) {
            (SocketAddr::V4(peer), SocketAddr::V4(server)) => {
                let mask = u32::from(session.mask);
                u32::from(*peer.ip()) & mask == u32::from(*server.ip()) & mask
            }
            _ => false,
        });
    if !allowed_peer
        || headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok())
            != Some(host.as_str())
        || headers
            .get(header::ORIGIN)
            .is_some_and(|value| value.as_bytes() != origin.as_bytes())
        || (request.uri().path() != "/"
            && headers
                .get("sec-fetch-site")
                .is_some_and(|value| value == "cross-site"))
    {
        return (StatusCode::FORBIDDEN, "请通过 LiteKit 提供的局域网地址访问").into_response();
    }
    let mut response = next.run(request).await;
    for (name, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("content-security-policy", "default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; connect-src 'self'; worker-src 'self'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'"),
    ] {
        response.headers_mut().insert(name, HeaderValue::from_static(value));
    }
    response
}

#[derive(Deserialize)]
struct PairInput {
    token: String,
}

#[derive(Serialize)]
struct PairCode {
    code: String,
}

async fn pair_request(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<PairInput>,
) -> Result<Response, ApiError> {
    let mut pair = session.pair.lock().unwrap();
    if pair.approved.is_some() || Instant::now() >= pair.expires || pair.secret != input.token {
        return Err(ApiError::new(
            StatusCode::GONE,
            "二维码已失效，请在电脑上重新生成",
        ));
    }
    if let Some(old) = pair.pending.iter().find(|candidate| {
        candidate.ip == peer_ip(peer) && cookie(&headers) == Some(candidate.id.as_str())
    }) {
        return Ok(Json(PairCode {
            code: old.code.clone(),
        })
        .into_response());
    }
    if pair.pending.len() >= MAX_PAIR_REQUESTS {
        return Err(ApiError::new(
            StatusCode::TOO_MANY_REQUESTS,
            "请求过多，请在电脑上刷新二维码",
        ));
    }
    let id = random_token();
    let code = loop {
        let code = format!("{:06}", OsRng.gen_range(0..1_000_000));
        if !pair.pending.iter().any(|entry| entry.code == code) {
            break code;
        }
    };
    pair.pending.push(PairRequest {
        id: id.clone(),
        ip: peer_ip(peer),
        code: code.clone(),
    });
    let mut response = Json(PairCode { code }).into_response();
    response.headers_mut().insert(
        header::SET_COOKIE,
        HeaderValue::from_str(&format!(
            "{COOKIE_NAME}={id}; HttpOnly; SameSite=Strict; Path=/"
        ))
        .unwrap(),
    );
    Ok(response)
}

#[derive(Serialize)]
struct PhoneState {
    phase: &'static str,
    code: Option<String>,
    transfers: Vec<TransferView>,
}

async fn phone_state(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Json<PhoneState> {
    let pair = session.pair.lock().unwrap();
    let id = cookie(&headers);
    let approved = pair
        .approved
        .as_ref()
        .is_some_and(|entry| id == Some(entry.id.as_str()) && entry.ip == peer_ip(peer));
    let pending = (Instant::now() < pair.expires)
        .then(|| {
            pair.pending
                .iter()
                .find(|entry| id == Some(entry.id.as_str()) && entry.ip == peer_ip(peer))
        })
        .flatten();
    Json(PhoneState {
        phase: if approved {
            "connected"
        } else if pending.is_some() {
            "pending"
        } else {
            "unpaired"
        },
        code: pending.map(|entry| entry.code.clone()),
        transfers: if approved {
            session
                .views()
                .into_iter()
                .filter(|view| view.direction == Direction::Upload || view.sha256.is_some())
                .collect()
        } else {
            Vec::new()
        },
    })
}

fn peer_ip(peer: SocketAddr) -> Ipv4Addr {
    match peer {
        SocketAddr::V4(peer) => *peer.ip(),
        SocketAddr::V6(_) => Ipv4Addr::UNSPECIFIED,
    }
}

#[derive(Deserialize)]
struct UploadInput {
    name: String,
    size: u64,
}

#[derive(Serialize)]
struct UploadAck {
    id: String,
    offset: u64,
}

async fn begin_upload(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<UploadInput>,
) -> Result<Json<UploadAck>, ApiError> {
    session.require_peer(peer_ip(peer), &headers)?;
    let name = safe_filename(&input.name)?;
    let directory = session.receive_dir.clone();
    let (file, path) = tokio::task::spawn_blocking(move || {
        if fs2::available_space(&directory)? < input.size {
            return Err(io::Error::other("接收目录剩余空间不足"));
        }
        tempfile::Builder::new()
            .prefix(".litekit-")
            .suffix(".part")
            .tempfile_in(directory)
            .map(|file| file.into_parts())
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "创建临时文件失败"))?
    .map_err(ApiError::disk)?;
    let id = random_token();
    session.insert_transfer(Arc::new(Transfer {
        view: Mutex::new(TransferView {
            id: id.clone(),
            name,
            size: input.size,
            done: 0,
            sha256: None,
            direction: Direction::Upload,
            phase: Phase::Running,
            error: None,
        }),
        file: FileKind::Upload(AsyncMutex::new(Some(Upload {
            file: File::from_std(file),
            path,
            hash: Sha256::new(),
            offset: 0,
        }))),
        stop: session.stop.child_token(),
    }))?;
    Ok(Json(UploadAck { id, offset: 0 }))
}

#[derive(Deserialize)]
struct ChunkOffset {
    offset: u64,
}

async fn upload_chunk(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RoutePath(id): RoutePath<String>,
    Query(input): Query<ChunkOffset>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<UploadAck>, ApiError> {
    session.require_peer(peer_ip(peer), &headers)?;
    let transfer = session.transfer(&id)?;
    let size = transfer.view.lock().unwrap().size;
    if input.offset >= size || input.offset % CHUNK_SIZE as u64 != 0 {
        return Err(ApiError::new(StatusCode::BAD_REQUEST, "文件分块的位置无效"));
    }
    let expected = (size - input.offset).min(CHUNK_SIZE as u64) as usize;
    let data = tokio::select! {
        _ = transfer.stop.cancelled() => return Err(ApiError::new(StatusCode::GONE, "上传已取消")),
        result = async {
            let permit = session.uploads.clone().acquire_owned().await
                .map_err(|_| ApiError::new(StatusCode::GONE, "互传会话已结束"))?;
            let bytes = tokio::time::timeout(Duration::from_secs(60), to_bytes(body, expected))
                .await.map_err(|_| ApiError::new(StatusCode::REQUEST_TIMEOUT, "接收分块超时"))?
                .map_err(|_| ApiError::new(StatusCode::BAD_REQUEST, "分块读取失败或长度超限"))?;
            if bytes.len() != expected {
                return Err(ApiError::new(StatusCode::BAD_REQUEST, "分块长度不匹配"));
            }
            Ok::<_, ApiError>((permit, bytes))
        } => result?,
    };

    // 请求断开后仍完成已经收到的分块，重试同一偏移时返回已经确认的位置。
    let offset = tokio::spawn(async move {
        let (_permit, bytes) = data;
        let FileKind::Upload(upload) = &transfer.file else {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "找不到上传任务"));
        };
        let mut upload = upload.lock().await;
        let current = upload
            .as_mut()
            .filter(|_| !transfer.stop.is_cancelled())
            .ok_or_else(|| ApiError::new(StatusCode::GONE, "上传已结束"))?;
        if input.offset < current.offset {
            return Ok(current.offset);
        }
        if input.offset != current.offset {
            return Err(ApiError::new(StatusCode::CONFLICT, "请按顺序上传文件分块"));
        }
        let write = async {
            current
                .file
                .seek(io::SeekFrom::Start(current.offset))
                .await?;
            current.file.write_all(&bytes).await?;
            current.file.flush().await
        }
        .await;
        if let Err(error) = write {
            upload.take();
            let error = ApiError::disk(error);
            let mut view = transfer.view.lock().unwrap();
            view.phase = Phase::Failed;
            view.error = Some(error.message.clone());
            return Err(error);
        }
        current.hash.update(&bytes);
        current.offset += bytes.len() as u64;
        transfer.view.lock().unwrap().done = current.offset;
        Ok(current.offset)
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "写入分块失败"))??;
    Ok(Json(UploadAck { id, offset }))
}

#[derive(Deserialize)]
struct FinishInput {
    sha256: String,
}

async fn finish_upload(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RoutePath(id): RoutePath<String>,
    headers: HeaderMap,
    Json(input): Json<FinishInput>,
) -> Result<Json<TransferView>, ApiError> {
    session.require_peer(peer_ip(peer), &headers)?;
    let transfer = session.transfer(&id)?;
    let directory = session.receive_dir.clone();
    // 持有任务锁直到落盘结束，取消与完成请求按先后顺序生效。
    let view = tokio::spawn(async move {
        let FileKind::Upload(upload) = &transfer.file else {
            return Err(ApiError::new(StatusCode::NOT_FOUND, "找不到上传任务"));
        };
        let mut upload = upload.lock().await;
        let snapshot = transfer.view.lock().unwrap().clone();
        if snapshot.phase == Phase::Complete && snapshot.sha256.as_deref() == Some(&input.sha256) {
            return Ok(snapshot);
        }
        let current = upload
            .as_ref()
            .filter(|_| !transfer.stop.is_cancelled())
            .ok_or_else(|| ApiError::new(StatusCode::GONE, "上传已结束"))?;
        if current.offset != snapshot.size {
            return Err(ApiError::new(StatusCode::CONFLICT, "文件尚未收齐"));
        }
        let hash = hex::encode(current.hash.clone().finalize());
        let current = upload.take().unwrap();
        let result = async {
            if hash != input.sha256 {
                return Err(ApiError::new(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "SHA-256 校验失败",
                ));
            }
            current.file.sync_all().await.map_err(ApiError::disk)?;
            drop(current.file);
            if transfer.stop.is_cancelled() {
                return Err(ApiError::new(StatusCode::GONE, "上传已取消"));
            }
            tokio::task::spawn_blocking(move || {
                save_without_overwriting(current.path, &directory, &snapshot.name)
            })
            .await
            .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "保存文件失败"))?
            .map_err(ApiError::disk)
        }
        .await;
        let mut view = transfer.view.lock().unwrap();
        match result {
            Ok(name) => {
                view.name = name;
                view.sha256 = Some(hash);
                view.phase = Phase::Complete;
                Ok(view.clone())
            }
            Err(error) => {
                view.phase = Phase::Failed;
                view.error = Some(error.message.clone());
                Err(error)
            }
        }
    })
    .await
    .map_err(|_| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, "保存上传失败"))??;
    Ok(Json(view))
}

async fn cancel_upload(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RoutePath(id): RoutePath<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    session.require_peer(peer_ip(peer), &headers)?;
    session
        .cancel(&id, true)
        .await
        .map_err(|e| ApiError::new(StatusCode::NOT_FOUND, e))?;
    Ok(StatusCode::NO_CONTENT)
}

fn safe_filename(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim_end_matches([' ', '.']);
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let upper = stem.to_ascii_uppercase();
    let reserved = matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || upper
        .strip_prefix("COM")
        .or_else(|| upper.strip_prefix("LPT"))
        .is_some_and(|digit| {
            matches!(
                digit,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    if name.is_empty()
        || name.encode_utf16().count() > 235
        || reserved
        || name.chars().any(|ch| {
            ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
    {
        return Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "文件名不受 Windows 支持，请在手机上重命名后重试",
        ));
    }
    Ok(name.into())
}

fn save_without_overwriting(
    mut temp: tempfile::TempPath,
    directory: &Path,
    name: &str,
) -> io::Result<String> {
    for index in 0..10_000 {
        let candidate = if index == 0 {
            name.to_owned()
        } else {
            match name.rsplit_once('.') {
                Some((stem, ext)) if !stem.is_empty() => format!("{stem} ({index}).{ext}"),
                _ => format!("{name} ({index})"),
            }
        };
        match temp.persist_noclobber(directory.join(&candidate)) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => temp = error.path,
            Err(error) => return Err(error.error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "同名文件过多"))
}

fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (first, last) = value.strip_prefix("bytes=")?.split_once('-')?;
    if size == 0 {
        return None;
    }
    if first.is_empty() {
        let suffix: u64 = last.parse().ok()?;
        return (suffix > 0).then(|| (size.saturating_sub(suffix), size));
    }
    let start: u64 = first.parse().ok()?;
    let end = if last.is_empty() {
        size
    } else {
        last.parse::<u64>().ok()?.saturating_add(1).min(size)
    };
    (start < end).then_some((start, end))
}

fn attachment(name: &str) -> String {
    use std::fmt::Write as _;
    let mut encoded = String::new();
    let mut fallback = String::new();
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_') {
            encoded.push(byte as char);
            fallback.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
            fallback.push('_');
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

async fn download(
    State(session): State<Arc<Session>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    RoutePath(id): RoutePath<String>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    session.require_peer(peer_ip(peer), &headers)?;
    let transfer = session.transfer(&id)?;
    let FileKind::Download { path, .. } = &transfer.file else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "找不到已共享的文件"));
    };
    let view = transfer.view.lock().unwrap().clone();
    let Some(hash) = view.sha256 else {
        return Err(ApiError::new(StatusCode::CONFLICT, "文件正在准备"));
    };
    let etag = format!("\"{hash}\"");
    let requested = headers.get(header::RANGE).filter(|_| {
        headers
            .get(header::IF_RANGE)
            .is_none_or(|value| value.as_bytes() == etag.as_bytes())
    });
    let (start, end, status) = if let Some(value) = requested {
        let Some((start, end)) = value
            .to_str()
            .ok()
            .and_then(|value| byte_range(value, view.size))
        else {
            let mut result = StatusCode::RANGE_NOT_SATISFIABLE.into_response();
            result.headers_mut().insert(
                header::CONTENT_RANGE,
                HeaderValue::from_str(&format!("bytes */{}", view.size)).unwrap(),
            );
            return Ok(result);
        };
        (start, end, StatusCode::PARTIAL_CONTENT)
    } else {
        (0, view.size, StatusCode::OK)
    };
    let mut result = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header(header::CONTENT_DISPOSITION, attachment(&view.name))
        .header(header::CONTENT_LENGTH, end - start)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, etag);
    if status == StatusCode::PARTIAL_CONTENT {
        result = result.header(
            header::CONTENT_RANGE,
            format!("bytes {start}-{}/{}", end - 1, view.size),
        );
    }
    if method == Method::HEAD {
        return Ok(result.body(Body::empty()).unwrap());
    }
    let mut file = File::open(path)
        .await
        .map_err(|_| ApiError::new(StatusCode::NOT_FOUND, "文件已无法读取"))?;
    file.seek(io::SeekFrom::Start(start))
        .await
        .map_err(|_| ApiError::new(StatusCode::CONFLICT, "文件范围已变更"))?;
    {
        let mut view = transfer.view.lock().unwrap();
        if view.phase != Phase::Complete {
            view.phase = if view.size == 0 {
                Phase::Complete
            } else {
                Phase::Running
            };
        }
    }
    let stream = futures_util::stream::try_unfold(
        (file, start, transfer),
        move |(mut file, position, transfer)| async move {
            if position == end {
                return Ok(None);
            }
            let mut bytes = vec![0; (end - position).min(READ_SIZE as u64) as usize];
            let read = tokio::select! {
                biased;
                _ = transfer.stop.cancelled() => return Err(io::Error::new(io::ErrorKind::Interrupted, "传输已取消")),
                result = file.read(&mut bytes) => result?,
            };
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "文件在发送时结束",
                ));
            }
            bytes.truncate(read);
            let next = position + read as u64;
            record_download_range(&transfer, position, next);
            Ok(Some((bytes, (file, next, transfer))))
        },
    );
    Ok(result.body(Body::from_stream(stream)).unwrap())
}

fn record_download_range(transfer: &Transfer, start: u64, end: u64) {
    let FileKind::Download { ranges, .. } = &transfer.file else {
        return;
    };
    let mut ranges = ranges.lock().unwrap();
    let first = ranges.partition_point(|range| range.1 < start);
    let last = ranges.partition_point(|range| range.0 <= end);
    let merged = ranges[first..last]
        .iter()
        .fold((start, end), |merged, range| {
            (merged.0.min(range.0), merged.1.max(range.1))
        });
    ranges.splice(first..last, [merged]);
    let mut view = transfer.view.lock().unwrap();
    view.done = ranges.iter().map(|(start, end)| end - start).sum();
    if view.done == view.size {
        view.phase = Phase::Complete;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    async fn pair(session: &Session, client: &reqwest::Client) -> String {
        let response = client
            .post(format!("http://{}/api/pair", session.address))
            .json(&serde_json::json!({ "token": session.pair.lock().unwrap().secret }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let cookie = response.headers()[header::SET_COOKIE]
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string();
        let request = session.snapshot().pairs.remove(0);
        session.decide(&request.id, true).unwrap();
        cookie
    }

    async fn init_upload(
        client: &reqwest::Client,
        base: &str,
        cookie: &str,
        name: &str,
        size: usize,
    ) -> String {
        client
            .post(format!("{base}/api/uploads"))
            .header(header::COOKIE, cookie)
            .json(&serde_json::json!({ "name": name, "size": size }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json::<serde_json::Value>()
            .await
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[tokio::test]
    async fn transfers_retry_and_keep_original_bytes_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let name = "原片🌄.mov";
        std::fs::write(dir.path().join(name), b"existing").unwrap();
        let session = Session::listen(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            dir.path().to_owned(),
        )
        .await
        .unwrap();
        let base = format!("http://{}", session.address);
        let client = client();
        let cookie = pair(&session, &client).await;

        assert_eq!(
            client
                .post(format!("{base}/api/uploads"))
                .header(header::COOKIE, &cookie)
                .header(header::ORIGIN, "http://other.test")
                .json(&serde_json::json!({ "name": "bad.txt", "size": 1 }))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::FORBIDDEN
        );
        let payload = [vec![42u8; CHUNK_SIZE], vec![7, 18, 33, 99]].concat();
        let id = init_upload(&client, &base, &cookie, name, payload.len()).await;
        for offset in [0, 0, CHUNK_SIZE] {
            let end = (offset + CHUNK_SIZE).min(payload.len());
            let response = client
                .put(format!("{base}/api/uploads/{id}/chunks?offset={offset}"))
                .header(header::COOKIE, &cookie)
                .body(payload[offset..end].to_vec())
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap();
            assert_eq!(response["offset"], end);
        }
        let sha256 = hex::encode(Sha256::digest(&payload));
        for _ in 0..2 {
            let finalized = client
                .post(format!("{base}/api/uploads/{id}"))
                .header(header::COOKIE, &cookie)
                .json(&serde_json::json!({ "sha256": sha256 }))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<serde_json::Value>()
                .await
                .unwrap();
            assert_eq!(finalized["name"], "原片🌄 (1).mov");
        }
        assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), b"existing");
        let transferred = dir.path().join("原片🌄 (1).mov");
        assert_eq!(std::fs::read(&transferred).unwrap(), payload);
        session.add_files(vec![transferred]).await.unwrap();
        let download_id = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                if let Some(item) = session.views().into_iter().find(|item| {
                    item.direction == Direction::Download && item.phase == Phase::Ready
                }) {
                    break item.id;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let url = format!("{base}/download/{download_id}");
        assert_eq!(
            client.get(&url).send().await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        let head = client
            .head(&url)
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert_eq!(
            head.headers()[header::CONTENT_LENGTH],
            payload.len().to_string()
        );
        assert!(head.headers()[header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("%F0%9F%8C%84"));
        let end = client
            .get(&url)
            .header(header::COOKIE, &cookie)
            .header(header::RANGE, "bytes=-4")
            .send()
            .await
            .unwrap();
        assert_eq!(end.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(end.bytes().await.unwrap().as_ref(), &[7, 18, 33, 99]);
        let whole = client
            .get(&url)
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(hex::encode(Sha256::digest(whole)), sha256);

        let bad = init_upload(&client, &base, &cookie, "bad.bin", 0).await;
        let failure = client
            .post(format!("{base}/api/uploads/{bad}"))
            .header(header::COOKIE, &cookie)
            .json(&serde_json::json!({ "sha256": "wrong" }))
            .send()
            .await
            .unwrap();
        assert_eq!(failure.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(!dir.path().join("bad.bin").exists());
        let partial = init_upload(&client, &base, &cookie, "cancelled.bin", 3).await;
        session.cancel(&partial, false).await.unwrap();
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        session.close();
    }

    #[tokio::test]
    async fn expired_qr_rejects_pairing_and_refresh_invalidates_old_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let session = Session::listen(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            dir.path().to_owned(),
        )
        .await
        .unwrap();
        let token = {
            let mut pair = session.pair.lock().unwrap();
            pair.expires = Instant::now();
            pair.secret.clone()
        };
        assert!(session.snapshot().url.is_none());
        let client = client();
        let url = format!("http://{}/api/pair", session.address);
        for _ in 0..2 {
            assert_eq!(
                client
                    .post(&url)
                    .json(&serde_json::json!({ "token": token }))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::GONE
            );
            session.refresh_code().unwrap();
        }
        let _ = pair(&session, &client).await;
        assert!(session.refresh_code().is_err());
        session.close();
    }

    #[test]
    fn filenames_and_ranges_reject_unsafe_inputs() {
        for name in [
            "..",
            "../outside",
            "a\\outside",
            "con.txt",
            "LPT¹.log",
            "x:y",
            "a\0b",
        ] {
            assert!(safe_filename(name).is_err(), "{name:?}");
        }
        assert_eq!(safe_filename("记录🌄.pdf").unwrap(), "记录🌄.pdf");
        assert_eq!(byte_range("bytes=2-8", 4), Some((2, 4)));
        assert_eq!(byte_range("bytes=4-", 4), None);
        assert_eq!(byte_range("bytes=0-1,2-3", 4), None);
    }

    #[tokio::test]
    #[ignore = "互传压力测试，需要临时目录至少 5 GB 可用空间"]
    async fn transfers_five_gigabytes_with_bounded_buffers() {
        use futures_util::StreamExt;
        const SIZE: usize = 5_000_000_000;
        let directory = tempfile::tempdir().unwrap();
        let session = Session::listen(
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::BROADCAST,
            directory.path().to_owned(),
        )
        .await
        .unwrap();
        let base = format!("http://{}", session.address);
        let client = client();
        let cookie = pair(&session, &client).await;
        let name = "大文件🧪.bin";
        let upload = init_upload(&client, &base, &cookie, name, SIZE).await;
        let block = axum::body::Bytes::from(vec![0x4c; CHUNK_SIZE]);
        let mut original_hash = Sha256::new();
        let upload_start = Instant::now();
        for offset in (0..SIZE).step_by(CHUNK_SIZE) {
            let size = (SIZE - offset).min(CHUNK_SIZE);
            let content = block.slice(..size);
            original_hash.update(&content);
            client
                .put(format!(
                    "{base}/api/uploads/{upload}/chunks?offset={offset}"
                ))
                .header(header::COOKIE, &cookie)
                .body(content)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .bytes()
                .await
                .unwrap();
        }
        let digest = hex::encode(original_hash.finalize());
        client
            .post(format!("{base}/api/uploads/{upload}"))
            .header(header::COOKIE, &cookie)
            .json(&serde_json::json!({ "sha256": digest }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        let uploaded_in = upload_start.elapsed().as_secs_f64();
        session
            .add_files(vec![directory.path().join(name)])
            .await
            .unwrap();
        let download = tokio::time::timeout(Duration::from_secs(240), async {
            loop {
                if let Some(item) = session.views().into_iter().find(|item| {
                    item.direction == Direction::Download && item.phase == Phase::Ready
                }) {
                    break item.id;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .unwrap();
        let download_start = Instant::now();
        let mut stream = client
            .get(format!("{base}/download/{download}"))
            .header(header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes_stream();
        let mut received = 0;
        let mut downloaded_hash = Sha256::new();
        while let Some(bytes) = stream.next().await {
            let bytes = bytes.unwrap();
            received += bytes.len();
            downloaded_hash.update(&bytes);
        }
        let downloaded_in = download_start.elapsed().as_secs_f64();
        assert_eq!(received, SIZE);
        assert_eq!(hex::encode(downloaded_hash.finalize()), digest);
        println!(
            "5 GB 回环传输：上传 {uploaded_in:.1} 秒，下载 {downloaded_in:.1} 秒，SHA-256 一致"
        );
        session.close();
    }
}
