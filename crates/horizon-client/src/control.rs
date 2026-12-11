//! Local control socket: lets a script or `horizon-ctl` drive a running game.
//!
//! Each connection sends commands as text lines and receives one JSON line per
//! command. Commands are executed on the game thread between frames; replies
//! that depend on a later frame (screenshots, benchmarks) arrive when ready.
//!
//! Two transports carry the same lines. On Linux and macOS the endpoint is a
//! Unix domain socket, chmodded 0600 after bind: its file permissions are the
//! only thing keeping other users from a connection that takes no auth line.
//! Where those don't exist (Windows), or when the endpoint
//! path ends in `.json`, the game listens on a random localhost TCP port and
//! writes `{"transport":"tcp","port":N,"token":"..."}` to the path, readable
//! only by its user; a client's first line must then be `auth TOKEN`.
use crate::block_entity_render::StaticCacheFrameStats;
use horizon_threads::alloc_count::{Counts, ON};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Instant,
};

#[cfg(unix)]
pub use std::os::unix::net::{UnixListener, UnixStream};

/// A connection to the control endpoint, over either transport.
pub enum Stream {
    #[cfg(unix)]
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    pub fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            #[cfg(unix)]
            Self::Unix(s) => Self::Unix(s.try_clone()?),
            Self::Tcp(s) => Self::Tcp(s.try_clone()?),
        })
    }
    /// A read timeout (None waits forever).
    pub fn set_read_timeout(&self, timeout: Option<std::time::Duration>) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(s) => s.set_read_timeout(timeout),
            Self::Tcp(s) => s.set_read_timeout(timeout),
        }
    }
}
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(s) => s.read(buf),
            Self::Tcp(s) => s.read(buf),
        }
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            #[cfg(unix)]
            Self::Unix(s) => s.write(buf),
            Self::Tcp(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            #[cfg(unix)]
            Self::Unix(s) => s.flush(),
            Self::Tcp(s) => s.flush(),
        }
    }
}

/// Whether the endpoint at `path` is a TCP port described by a JSON file.
pub fn uses_tcp(path: &Path) -> bool {
    !cfg!(unix) || path.extension().is_some_and(|e| e == "json")
}

/// The TCP endpoint file: (port, token).
fn read_endpoint(path: &Path) -> io::Result<(u16, String)> {
    let text = std::fs::read_to_string(path)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "not a control endpoint file");
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|_| bad())?;
    let port = v["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .ok_or_else(bad)?;
    let token = v["token"].as_str().ok_or_else(bad)?.to_owned();
    Ok((port, token))
}

/// Connect to a running game's control endpoint (and authenticate over TCP).
pub fn connect(path: &Path) -> io::Result<Stream> {
    private_dir(path, false)?;
    #[cfg(unix)]
    if !uses_tcp(path) {
        check_socket_file(path)?;
        return UnixStream::connect(path).map(Stream::Unix);
    }
    let (port, token) = read_endpoint(path)?;
    let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port))?;
    stream.set_nodelay(true)?;
    writeln!(stream, "auth {token}")?;
    let mut reply = String::new();
    BufReader::new(stream.try_clone()?).read_line(&mut reply)?;
    if !reply.contains("\"ok\"") {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("the game refused the token: {}", reply.trim()),
        ));
    }
    Ok(Stream::Tcp(stream))
}

/// 128 random bits from the OS's random generator, as 32 hex digits: the TCP endpoint's token, which
/// gates full control of the running game.
fn random_token() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("OS random generator");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Writes the endpoint file so that only this user can read it, even over an older file
/// (`horizon_server_files::private_file`).
use horizon_server_files::private_file::write_private;

/// Constant-time comparison of the presented token.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// One command line from a client, with the channel for its JSON reply.
pub struct Request {
    pub line: String,
    pub reply: mpsc::Sender<String>,
}

pub struct Server {
    path: PathBuf,
    requests: mpsc::Receiver<Request>,
    sender: mpsc::Sender<Request>,
    /// Clients connected now (an MCP server keeps one open; horizon-ctl one per command).
    clients: Arc<AtomicUsize>,
    /// Set when the server is dropped: the listener stops accepting and exits.
    closed: Arc<AtomicBool>,
    /// The TCP port, to wake the listener when closing.
    port: Option<u16>,
    /// `(dev, ino)` of the Unix socket this server bound, so dropping it
    /// removes only its own socket file, never a replacement bound since.
    #[cfg_attr(not(unix), allow(dead_code))]
    socket_id: Option<(u64, u64)>,
}

/// `$HORIZON_CONTROL`, else `horizon-control.sock` in the user's runtime
/// directory (`horizon-control.json` in the temporary directory on Windows).
pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("HORIZON_CONTROL") {
        return path.into();
    }
    if !cfg!(unix) {
        return std::env::temp_dir().join("horizon-control.json");
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .or_else(fallback_dir)
        .unwrap_or_else(std::env::temp_dir);
    dir.join("horizon-control.sock")
}

/// Without `$XDG_RUNTIME_DIR` (containers, some WSL and minimal setups), when the temporary
/// directory is shared by every user (`/tmp`), a folder of this user's own in it,
/// `horizon-<uid>`: a fixed name there let another user bind the socket first, so that
/// `--control` failed and `horizon-ctl` talked to theirs. [`private_dir`] checks it before the
/// socket is made or reached. A temporary directory of the user's own (macOS's `$TMPDIR`) is
/// used as it is. The launcher finds the endpoint the same way (`game_tools.rs`).
fn fallback_dir() -> Option<PathBuf> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let temp = std::env::temp_dir();
        let shared = std::fs::metadata(&temp).is_ok_and(|m| m.permissions().mode() & 0o002 != 0);
        let uid = own_uid().filter(|_| shared)?;
        Some(temp.join(format!("horizon-{uid}")))
    }
    #[cfg(not(unix))]
    None
}

/// This process's user: the effective uid. Never fails open the way reading
/// `/proc/self` (absent on macOS) or `$HOME` could.
#[cfg(unix)]
fn own_uid() -> Option<u32> {
    Some(rustix::process::geteuid().as_raw())
}

/// For an endpoint in [`fallback_dir`]: [`check_private`] on that folder. For every other
/// endpoint (the user's `$HORIZON_CONTROL`, the runtime directory, an explicit
/// `--control-socket`): [`check_socket_dir`] on the folder holding it.
fn private_dir(path: &Path, make: bool) -> io::Result<()> {
    match fallback_dir() {
        Some(dir) if path.parent() == Some(dir.as_path()) => check_private(&dir, make),
        _ => check_socket_dir(path),
    }
}

/// The folder holding an endpoint: a real folder owned by this user (or root, as `/tmp` is),
/// that other users cannot write to unless the sticky bit keeps them from removing
/// or replacing another user's endpoint there. The endpoint itself is owner-only (the Unix
/// socket is chmodded 0600, the TCP file written private), so a merely traversable folder
/// like a home directory, or a group-writable one under a group umask, is fine: neither lets
/// anyone else reach the endpoint, and a replacement planted by a group member is caught by
/// its owner on the client side ([`check_socket_file`]).
#[cfg(unix)]
fn check_socket_dir(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // `metadata` follows a link: the folder reached is the one checked.
    let meta = std::fs::metadata(dir)?;
    let mode = meta.permissions().mode();
    if !meta.is_dir()
        || own_uid().is_none_or(|uid| meta.uid() != 0 && uid != meta.uid())
        || (mode & 0o002 != 0 && mode & 0o1000 == 0)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} isn't a folder this user can trust for a control socket (mode {:04o}, owned by {}): it must be owned by this user or root and not world-writable without the sticky bit; set $HORIZON_CONTROL or $XDG_RUNTIME_DIR to a folder of this user's own",
                dir.display(),
                mode & 0o7777,
                meta.uid()
            ),
        ));
    }
    Ok(())
}
#[cfg(not(unix))]
fn check_socket_dir(_: &Path) -> io::Result<()> {
    Ok(())
}

/// A Unix socket file a client may talk to: a real socket, owned by this user (or root) and
/// not world-writable, so another user's process cannot have planted it in a shared
/// folder for `horizon-ctl` to mistake for the game. An older game's socket (its process
/// umask made it 0755, or 0775 under a group umask) passes: other users still cannot write
/// to it, so cannot connect either.
#[cfg(unix)]
fn check_socket_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    let meta = std::fs::symlink_metadata(path)?;
    let mode = meta.permissions().mode();
    if !meta.file_type().is_socket()
        || mode & 0o002 != 0
        || own_uid().is_none_or(|uid| meta.uid() != 0 && uid != meta.uid())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} isn't a control socket only this user may use (mode {:04o}, owned by {})",
                path.display(),
                mode & 0o7777,
                meta.uid()
            ),
        ));
    }
    Ok(())
}

/// Make a bound socket owner-only (0600) and check it is so. Only ever
/// called on the staging socket inside the fresh 0700 folder
/// [`bind_unix_private`] binds in: no other user can traverse that folder,
/// so nobody can swap the staging path for a symlink between bind and chmod
/// (a path-based chmod follows symlinks, and on Linux `fchmod` on a socket
/// fd does not change the pathname mode at all). The socket takes console
/// commands with no auth line, so its file permissions are the only thing
/// keeping other users out.
#[cfg(unix)]
fn restrict_socket(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{FileTypeExt, PermissionsExt};
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("chmod 0600 on control socket {}: {error}", path.display()),
        )
    })?;
    let meta = std::fs::symlink_metadata(path)?;
    let mode = meta.permissions().mode();
    if !meta.file_type().is_socket() || mode & 0o777 != 0o600 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "chmod 0600 on control socket {} left mode {:04o}",
                path.display(),
                mode & 0o7777
            ),
        ));
    }
    Ok(())
}

/// Bind the Unix listener so it is owner-only before anyone can connect:
/// bind it inside a fresh 0700 folder of this user's own beside the endpoint
/// (no other user can traverse in and connect during the window a
/// bind-then-chmod at the endpoint would leave), chmod it there, then
/// rename it into place. The listener keeps accepting on the renamed inode.
#[cfg(unix)]
fn bind_unix_private(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut dir = None;
    for _ in 0..100 {
        let candidate = parent.join(format!(
            ".horizon-control-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                dir = Some(candidate);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let Some(dir) = dir else {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no free folder for the private control-socket bind",
        ));
    };
    let bound = (|| -> io::Result<UnixListener> {
        // Our own folder just made: naming its mode here cannot be raced.
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;
        let staging = dir.join("s");
        let listener = UnixListener::bind(&staging)?;
        restrict_socket(&staging)?;
        std::fs::rename(&staging, path)?;
        Ok(listener)
    })();
    let _ = std::fs::remove_dir_all(&dir);
    bound
}

/// Whether something is listening at a Unix endpoint, probed with a raw
/// connect that applies no trust check: trust must not decide liveness, or
/// a live socket with a permissive mode or another owner looks stale and
/// gets unlinked from under its game. `Ok(true)` live, `Ok(false)` nothing
/// there (absent, or a crashed game's socket refusing the connection).
#[cfg(unix)]
fn unix_endpoint_live(path: &Path) -> io::Result<bool> {
    match UnixStream::connect(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        // Anything else (e.g. EACCES to another user's live socket) is
        // surfaced, never read as stale: only a refused connection is.
        Err(e) => Err(e),
    }
}

/// `dir` made (mode 0700) when `make`, and refused unless it is a real folder, this user's, that
/// no one else may enter.
#[cfg(unix)]
fn check_private(dir: &Path, make: bool) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    if make {
        match std::fs::DirBuilder::new().mode(0o700).create(dir) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
    }
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.is_dir()
        || meta.permissions().mode() & 0o077 != 0
        || own_uid().is_none_or(|uid| uid != meta.uid())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} isn't a folder only this user can open; set $HORIZON_CONTROL or $XDG_RUNTIME_DIR",
                dir.display()
            ),
        ));
    }
    Ok(())
}
#[cfg(not(unix))]
fn check_private(_: &Path, _: bool) -> io::Result<()> {
    Ok(())
}

/// Whether `path` can be an endpoint at all, without touching it: a Unix socket's path has a
/// length limit (`sockaddr_un`); a TCP endpoint is an ordinary file and has none.
pub fn check_path(path: &Path) -> io::Result<()> {
    if uses_tcp(path) {
        return Ok(());
    }
    #[cfg(unix)]
    std::os::unix::net::SocketAddr::from_pathname(path).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} bytes is too long for a Unix socket path; use a shorter one",
                path.as_os_str().len()
            ),
        )
    })?;
    Ok(())
}

impl Server {
    pub fn start(path: &Path) -> io::Result<Self> {
        check_path(path)?;
        private_dir(path, true)?;
        // An endpoint left by a crashed game refuses connections; replace it.
        // Liveness is probed raw, without the trust check `connect` applies:
        // a live socket must never be unlinked for its mode or owner, only a
        // refused (stale) one is removed.
        #[cfg(unix)]
        if !uses_tcp(path) && std::fs::symlink_metadata(path).is_ok() {
            match unix_endpoint_live(path) {
                Ok(true) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!(
                            "a game is already listening on {}; quit it first or pass another --control-socket",
                            path.display()
                        ),
                    ));
                }
                Ok(false) => std::fs::remove_file(path)?,
                Err(e) => return Err(e),
            }
        }
        if uses_tcp(path) && connect(path).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!(
                    "a game is already listening on {}; quit it first or pass another --control-socket",
                    path.display()
                ),
            ));
        }
        let (sender, requests) = mpsc::channel();
        let local = sender.clone();
        let clients = Arc::new(AtomicUsize::new(0));
        let counted = clients.clone();
        let closed = Arc::new(AtomicBool::new(false));
        let mut tcp_port = None;
        #[allow(unused_mut)]
        let mut socket_id = None;
        if uses_tcp(path) {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            let token = random_token();
            let port = listener.local_addr()?.port();
            tcp_port = Some(port);
            write_private(
                path,
                serde_json::json!({ "transport": "tcp", "port": port, "token": token }).to_string(),
            )?;
            spawn_listener(
                move || listener.accept().map(|(s, _)| s),
                sender,
                counted,
                closed.clone(),
                move |stream: TcpStream| {
                    let _ = stream.set_nodelay(true);
                    let mut stream = Stream::Tcp(stream);
                    authenticate(&mut stream, &token, AUTH_TIMEOUT).then_some(stream)
                },
                MAX_UNAUTHENTICATED,
            )?;
        } else {
            #[cfg(unix)]
            {
                // Bound owner-only inside a private folder and renamed into
                // place: no window where another user can connect to a
                // umask-mode socket, and no path-based chmod to race.
                let listener = bind_unix_private(path)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if let Ok(meta) = std::fs::symlink_metadata(path) {
                        socket_id = Some((meta.dev(), meta.ino()));
                    }
                }
                spawn_listener(
                    move || listener.accept().map(|(s, _)| s),
                    sender,
                    counted,
                    closed.clone(),
                    |s| Some(Stream::Unix(s)),
                    // The socket's file permissions keep other users out and it takes no auth line.
                    usize::MAX,
                )?;
            }
        }
        Ok(Self {
            path: path.to_owned(),
            requests,
            sender: local,
            clients,
            closed,
            port: tcp_port,
            socket_id,
        })
    }
    /// Commands from inside the process only (`--benchmark` without `--control`).
    pub fn local() -> Self {
        let (sender, requests) = mpsc::channel();
        Self {
            path: PathBuf::new(),
            requests,
            sender,
            clients: Arc::default(),
            closed: Arc::default(),
            port: None,
            socket_id: None,
        }
    }
    /// How many clients are connected.
    pub fn clients(&self) -> usize {
        self.clients.load(Ordering::Relaxed)
    }
    /// Sends commands as a socket client would, from another thread.
    pub fn sender(&self) -> mpsc::Sender<Request> {
        self.sender.clone()
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn try_recv(&self) -> Option<Request> {
        self.requests.try_recv().ok()
    }
}

/// How long a TCP client has to send its `auth` line, in all.
const AUTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
/// How many connections may wait on that line at once; more are closed unread, so a local process
/// cannot pile up idle threads in the game.
const MAX_UNAUTHENTICATED: usize = 8;

/// Accept connections on a thread, one more thread per client. At most `max_pending` may be inside
/// `accept` (still authenticating) at once.
fn spawn_listener<S: Send + 'static>(
    mut accept_next: impl FnMut() -> io::Result<S> + Send + 'static,
    sender: mpsc::Sender<Request>,
    clients: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    accept: impl Fn(S) -> Option<Stream> + Send + Sync + 'static,
    max_pending: usize,
) -> io::Result<()> {
    let accept = std::sync::Arc::new(accept);
    let pending = Arc::new(AtomicUsize::new(0));
    thread::Builder::new()
        .name("horizon-control".into())
        .spawn(move || {
            loop {
                let next = accept_next();
                if closed.load(Ordering::Relaxed) {
                    return;
                }
                let Ok(stream) = next else {
                    thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                };
                if pending.fetch_add(1, Ordering::AcqRel) >= max_pending {
                    pending.fetch_sub(1, Ordering::AcqRel);
                    continue;
                }
                let sender = sender.clone();
                let accept = accept.clone();
                let clients = clients.clone();
                let counted = pending.clone();
                let spawned = thread::Builder::new()
                    .name("horizon-control-client".into())
                    .spawn(move || {
                        let accepted = accept(stream);
                        counted.fetch_sub(1, Ordering::AcqRel);
                        if let Some(stream) = accepted {
                            clients.fetch_add(1, Ordering::Relaxed);
                            serve(stream, &sender);
                            clients.fetch_sub(1, Ordering::Relaxed);
                        }
                    });
                if spawned.is_err() {
                    pending.fetch_sub(1, Ordering::AcqRel);
                }
            }
        })?;
    Ok(())
}

/// The first line of a TCP client must be `auth TOKEN`, sent within `timeout` in all.
fn authenticate(stream: &mut Stream, token: &str, timeout: std::time::Duration) -> bool {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    let deadline = std::time::Instant::now() + timeout;
    // Read the line byte by byte so nothing after it is buffered away.
    while line.len() < 256 {
        // A deadline for the whole line, so a client sending a byte at a time cannot hold on.
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() || stream.set_read_timeout(Some(left)).is_err() {
            return false;
        }
        match stream.read(&mut byte) {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            _ => return false,
        }
    }
    let line = String::from_utf8_lossy(&line);
    let ok = line
        .trim()
        .strip_prefix("auth ")
        .is_some_and(|t| same_token(t.trim(), token));
    let reply = if ok {
        r#"{"ok":true}"#
    } else {
        r#"{"error":"bad or missing token: the first line must be auth TOKEN"}"#
    };
    let _ = writeln!(stream, "{reply}");
    // An authenticated client may idle between commands.
    ok && stream.set_read_timeout(None).is_ok()
}

impl Drop for Server {
    fn drop(&mut self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        // Wake the listener so it sees `closed` and exits (agent control turned off in-game).
        self.closed.store(true, Ordering::Relaxed);
        match self.port {
            Some(port) => drop(TcpStream::connect((Ipv4Addr::LOCALHOST, port))),
            #[cfg(unix)]
            None => drop(UnixStream::connect(&self.path)),
            #[cfg(not(unix))]
            None => {}
        }
        // Remove only the socket file this server bound: a replacement bound
        // at the same path since (this server was unlinked from under a live
        // listener, or the path was reused) keeps its file.
        #[cfg(unix)]
        if self.port.is_none() {
            use std::os::unix::fs::MetadataExt;
            let mine = self.socket_id.is_some_and(|id| {
                std::fs::symlink_metadata(&self.path)
                    .is_ok_and(|meta| (meta.dev(), meta.ino()) == id)
            });
            if mine {
                let _ = std::fs::remove_file(&self.path);
            }
            return;
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The longest request line a connection may send. The game reads and parses a request on its
/// own thread between two ticks, so one without bound could stall the server (a proxy's
/// `player-import` carries a whole player, a few hundred kilobytes at most).
const MAX_LINE: u64 = 16 << 20;

fn serve(stream: Stream, sender: &mpsc::Sender<Request>) {
    let Ok(mut writer) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    loop {
        let mut bytes = Vec::new();
        match (&mut reader)
            .take(MAX_LINE + 1)
            .read_until(b'\n', &mut bytes)
        {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if bytes.len() as u64 > MAX_LINE {
            let _ = writeln!(writer, r#"{{"error":"the request is longer than 16 MiB"}}"#);
            return;
        }
        let Ok(line) = String::from_utf8(bytes) else {
            return;
        };
        let line = line.trim_end_matches(['\n', '\r']).to_owned();
        if line.trim().is_empty() {
            continue;
        }
        let (reply, response) = mpsc::channel();
        if sender.send(Request { line, reply }).is_err() {
            return;
        }
        // The game dropping the reply sender means it exited mid-command.
        let text = response
            .recv()
            .unwrap_or_else(|_| r#"{"error":"game exited"}"#.to_owned());
        if writeln!(writer, "{text}").is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn the_fallback_socket_folder_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(format!("horizon-control-dir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        // Made 0700 when missing, and then fine to reach.
        let made = base.join("made");
        super::check_private(&made, true).unwrap();
        let mode = std::fs::metadata(&made).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        super::check_private(&made, false).unwrap();
        // One another user could enter or write: refused, made or not.
        let open = base.join("open");
        std::fs::create_dir(&open).unwrap();
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(super::check_private(&open, true).is_err());
        assert!(super::check_private(&open, false).is_err());
        // A link to a private folder, or a file: refused.
        std::os::unix::fs::symlink(&made, base.join("link")).unwrap();
        assert!(super::check_private(&base.join("link"), false).is_err());
        std::fs::write(base.join("file"), b"").unwrap();
        assert!(super::check_private(&base.join("file"), true).is_err());
        // Missing and not to be made: an error, not a folder made by whoever connects.
        assert!(super::check_private(&base.join("missing"), false).is_err());
        assert!(!base.join("missing").exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    use super::*;
    use std::time::Duration;

    /// A bound Unix socket is owner-only (0600) even in a merely traversable folder, whatever
    /// the process umask gave bind (0755 under a normal umask): the chmod is what keeps other
    /// users out, there being no auth line on this transport.
    #[cfg(unix)]
    #[test]
    fn a_unix_control_socket_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hz-sock-mode-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("c.sock");
        let server = Server::start(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // This user can still reach it.
        assert!(connect(&path).is_ok());
        drop(server);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An explicit socket in a world-writable folder others can rename in is refused
    /// before anything is bound; the sticky bit (as on `/tmp`) is what makes a shared folder
    /// safe enough, since it keeps others from removing the socket. Group-writable (a
    /// group umask's 0775) is fine: the socket itself is owner-only there.
    #[cfg(unix)]
    #[test]
    fn a_control_socket_in_a_world_writable_folder_is_refused_unless_sticky() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hz-sock-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("c.sock");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(Server::start(&path).is_err());
        assert!(!path.exists(), "a refused folder must bind nothing");
        for mode in [0o775, 0o1777] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
            let server = Server::start(&path).unwrap();
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600,
                "mode {mode:04o}"
            );
            drop(server);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A client refuses a socket another user could write to (planted in a shared folder, or
    /// left by an older game under a permissive umask) instead of mistaking it for the game.
    #[cfg(unix)]
    #[test]
    fn connect_refuses_a_world_writable_socket() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hz-sock-client-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("c.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(connect(&path).is_err());
        // An older game's socket under a group umask (0775) is still this user's own.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o775)).unwrap();
        assert!(connect(&path).is_ok());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        if let Err(error) = connect(&path) {
            panic!("an owner-only socket of this user must connect: {error:?}");
        }
        drop(_listener);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A live socket is never unlinked for failing the trust check: `start`
    /// probes liveness raw and refuses, leaving the other game's socket (and
    /// its listener) exactly as it was. A crashed game's stale 0777 socket
    /// refuses the probe connection and is replaced, owner-only.
    #[cfg(unix)]
    #[test]
    fn start_refuses_a_live_socket_and_replaces_only_a_stale_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hz-sock-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("c.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            Server::start(&path).is_err(),
            "a live socket refuses a second start"
        );
        assert!(path.exists(), "the live socket file was not unlinked");
        assert!(
            UnixStream::connect(&path).is_ok(),
            "the live listener still answers"
        );
        drop(listener);
        // The listener is gone; its file is a stale 0777 socket: replaced.
        let server = Server::start(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Dropping a server removes only the socket file it bound: a
    /// replacement bound at the same path keeps its file.
    #[cfg(unix)]
    #[test]
    fn dropping_a_server_keeps_a_replacement_socket_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("hz-sock-drop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("c.sock");
        let first = Server::start(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let second = Server::start(&path).unwrap();
        drop(first);
        assert!(path.exists(), "the replacement's socket file survives");
        assert!(UnixStream::connect(&path).is_ok());
        drop(second);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Binding never chmods through a symlink at the endpoint path: the
    /// socket is made owner-only at its staging path inside the private
    /// folder, and the rename replaces the symlink itself, leaving its
    /// target's mode untouched.
    #[cfg(unix)]
    #[test]
    fn binding_a_socket_never_chmods_through_a_symlink() {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("hz-sock-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = dir.join("c.sock");
        let victim = dir.join("victim");
        std::fs::write(&victim, b"x").unwrap();
        std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o644)).unwrap();
        std::os::unix::fs::symlink(&victim, &path).unwrap();
        let listener = bind_unix_private(&path).unwrap();
        assert_eq!(
            std::fs::metadata(&victim).unwrap().permissions().mode() & 0o777,
            0o644,
            "the symlink target keeps its mode"
        );
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(meta.file_type().is_socket(), "the endpoint is the socket");
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A listener on 127.0.0.1 as the game runs it, with the given auth timeout and cap.
    fn silent_listener(timeout: Duration, max_pending: usize) -> u16 {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sender, _requests) = mpsc::channel();
        spawn_listener(
            move || listener.accept().map(|(s, _)| s),
            sender,
            Arc::default(),
            Arc::default(),
            move |s: TcpStream| {
                let mut stream = Stream::Tcp(s);
                authenticate(&mut stream, "token", timeout).then_some(stream)
            },
            max_pending,
        )
        .unwrap();
        port
    }

    /// Whether the game closed the connection (end of stream or reset), rather than the read timing out.
    fn closed_by_game(client: &mut TcpStream) -> bool {
        client
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        client.read(&mut [0u8; 1]).map_or_else(
            |e| {
                !matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                )
            },
            |n| n == 0,
        )
    }

    #[test]
    fn a_connection_that_sends_nothing_is_closed_after_the_timeout() {
        let port = silent_listener(Duration::from_millis(200), 8);
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let start = std::time::Instant::now();
        assert!(closed_by_game(&mut client));
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn a_connection_that_drips_bytes_is_closed_at_the_deadline_of_the_whole_line() {
        // A byte every 100 ms never leaves a 300 ms gap, and never ends the line: only a deadline for
        // the whole line closes it (a fresh timeout per byte would hold it for the 3 s of dripping).
        let port = silent_listener(Duration::from_millis(300), 8);
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let mut dripping = client.try_clone().unwrap();
        let drip = std::thread::spawn(move || {
            for _ in 0..30 {
                if dripping.write_all(b"a").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let start = std::time::Instant::now();
        assert!(closed_by_game(&mut client));
        assert!(start.elapsed() < Duration::from_millis(1500));
        drip.join().unwrap();
    }

    #[test]
    fn connections_beyond_the_pending_cap_are_closed_at_once() {
        // Two silent clients fill the cap; with a long timeout only the cap can close the third.
        let port = silent_listener(Duration::from_secs(60), 2);
        let _held: Vec<_> = (0..2)
            .map(|_| TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap())
            .collect();
        let mut third = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        assert!(closed_by_game(&mut third));
    }

    #[test]
    fn an_authenticated_client_may_idle_past_the_timeout() {
        let port = silent_listener(Duration::from_millis(100), 8);
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        writeln!(client, "auth token").unwrap();
        let mut reply = String::new();
        BufReader::new(client.try_clone().unwrap())
            .read_line(&mut reply)
            .unwrap();
        assert!(reply.contains("ok"));
        std::thread::sleep(Duration::from_millis(400));
        client
            .set_read_timeout(Some(Duration::from_millis(100)))
            .unwrap();
        let idle = client.read(&mut [0u8; 1]).unwrap_err();
        assert!(matches!(
            idle.kind(),
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
        ));
    }

    /// The check agrees with the system at every length around its limit.
    #[cfg(unix)]
    #[test]
    fn check_path_says_what_bind_does() {
        let dir = std::env::temp_dir().join(format!("hz-sock-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut fits, mut too_long) = (false, false);
        for len in 1..=150 {
            let path = dir.join("x".repeat(len));
            let bound = UnixListener::bind(&path).is_ok();
            assert_eq!(check_path(&path).is_ok(), bound, "{}", path.display());
            let _ = std::fs::remove_file(&path);
            fits |= bound;
            too_long |= !bound;
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(fits && too_long, "the lengths tried must cross the limit");
    }

    /// A `.json` endpoint is a file and TCP: the socket limit is not its limit.
    #[test]
    #[ignore = "daily"]
    fn long_tcp_endpoint_opens() {
        let dir = std::env::temp_dir().join(format!("hz-long-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{}.json", "x".repeat(150)));
        let server = Server::start(&path);
        assert!(server.is_ok(), "{:?}", server.err());
        drop(server);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore = "daily"]
    fn tcp_endpoint_round_trip() {
        let path =
            std::env::temp_dir().join(format!("horizon-ctl-test-{}.json", std::process::id()));
        let server = Server::start(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"tcp\""));
        let mut client = connect(&path).unwrap();
        writeln!(client, "status").unwrap();
        let request = loop {
            if let Some(r) = server.try_recv() {
                break r;
            }
            thread::sleep(std::time::Duration::from_millis(5));
        };
        assert_eq!(request.line, "status");
        request.reply.send(r#"{"ok":true}"#.into()).unwrap();
        let mut reply = String::new();
        BufReader::new(client).read_line(&mut reply).unwrap();
        assert_eq!(reply.trim(), r#"{"ok":true}"#);
        drop(server);
        assert!(!path.exists());
    }

    /// A request past the limit is answered with an error and never reaches the game.
    #[test]
    #[ignore = "daily"]
    fn a_request_longer_than_the_limit_is_refused() {
        let path =
            std::env::temp_dir().join(format!("horizon-ctl-long-{}.json", std::process::id()));
        let server = Server::start(&path).unwrap();
        let client = connect(&path).unwrap();
        let mut writing = client.try_clone().unwrap();
        // The server stops reading at the limit and closes: the rest may not be taken.
        let writer = thread::spawn(move || {
            let chunk = vec![b'x'; 1 << 20];
            for _ in 0..=(MAX_LINE >> 20) {
                if writing.write_all(&chunk).is_err() {
                    return;
                }
            }
            let _ = writing.write_all(b"\n");
        });
        let mut reply = String::new();
        BufReader::new(client).read_line(&mut reply).unwrap();
        assert!(reply.contains("longer than"), "{reply}");
        let _ = writer.join();
        assert!(
            server.try_recv().is_none(),
            "the game was handed the request"
        );
        drop(server);
    }

    #[test]
    #[ignore = "daily"]
    fn tcp_refuses_a_wrong_token() {
        let path =
            std::env::temp_dir().join(format!("horizon-ctl-bad-{}.json", std::process::id()));
        let _server = Server::start(&path).unwrap();
        let (port, _) = read_endpoint(&path).unwrap();
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        writeln!(stream, "auth nope").unwrap();
        let mut reply = String::new();
        BufReader::new(stream).read_line(&mut reply).unwrap();
        assert!(reply.contains("error"));
    }

    #[test]
    fn tokens_differ() {
        assert_ne!(random_token(), random_token());
        assert_eq!(random_token().len(), 32);
        assert!(same_token("abc", "abc") && !same_token("abc", "abd") && !same_token("a", "ab"));
    }

    #[test]
    fn the_series_cover_every_frame_the_summary_counts() {
        let mut stats = FrameStats::default();
        for ms in [4.0, 5.0, 6.0] {
            stats.record(ms);
            stats.record_cpu(ms / 2.0);
        }
        let mut summary = stats.summary();
        assert!(summary.get("frame_ms").is_none());
        stats.add_series(&mut summary);
        assert_eq!(summary["frame_ms"], serde_json::json!([4.0, 5.0, 6.0]));
        assert_eq!(summary["cpu_ms"], serde_json::json!([2.0, 2.5, 3.0]));
        assert_eq!(summary["gpu_ms"], serde_json::json!([]));
        assert_eq!(summary["frames"], 3);
    }

    #[test]
    fn frame_summary_reports_block_entity_cache_work() {
        let mut stats = FrameStats::default();
        stats.record(10.0);
        stats.record_cpu(5.0);
        stats.record_block_entities(StaticCacheFrameStats {
            snapshot_rebuilds: 2,
            snapshot_bytes_built: 128,
            static_bytes_uploaded: 96,
            static_entities_drawn: 4,
            dynamic_entities_drawn: 3,
            ..Default::default()
        });

        let summary = stats.summary();
        assert_eq!(summary["static_snapshot_rebuilds"], 2);
        assert_eq!(summary["static_snapshot_bytes_built"], 128);
        assert_eq!(summary["static_bytes_uploaded"], 96);
        assert_eq!(summary["static_entities_drawn"], 4);
        assert_eq!(summary["dynamic_entities_drawn"], 3);
        assert_eq!(summary["static_entities_drawn_avg_per_frame"], 4.0);
        assert_eq!(summary["dynamic_entities_drawn_avg_per_frame"], 3.0);
    }

    fn counts(allocs: u64, bytes: u64, frees: u64, freed: u64) -> Counts {
        Counts {
            allocs,
            bytes,
            frees,
            freed,
        }
    }

    #[test]
    fn allocations_are_summarized_per_frame_and_per_second() {
        let mut stats = FrameStats::default();
        let start = Instant::now();
        for (i, a) in [100u64, 200, 300, 400, 1000].into_iter().enumerate() {
            // Window: 10 blocks kept; process: twice the blocks, 1 MiB per 100, 20 blocks and 1 MiB kept.
            let window = counts(a, a * 1024, a - 10, 0);
            let all = counts(
                2 * a,
                (2 * a / 100) << 20,
                2 * a - 20,
                ((2 * a / 100) - 1) << 20,
            );
            stats.record_allocs(window, all, start + Duration::from_millis(100 * i as u64));
        }
        let alloc = stats.alloc_summary();
        let window = &alloc["window_thread"];
        assert_eq!(window["allocs_per_frame"]["avg"], 400.0);
        assert_eq!(window["allocs_per_frame"]["p50"], 300.0);
        assert_eq!(window["allocs_per_frame"]["p95"], 1000.0);
        assert_eq!(window["allocs_per_frame"]["max"], 1000.0);
        assert_eq!(window["kib_per_frame"]["p50"], 300.0);
        assert_eq!(window["frees_per_frame_avg"], 390.0);
        // The first frame only starts the clock: the rates cover the four after it, 0.4 s.
        let process = &alloc["process"];
        assert_eq!(process["allocs_per_s"], 9500.0);
        assert_eq!(process["frees_per_s"], 9300.0);
        assert_eq!(process["mib_per_s"], 95.0);
        assert_eq!(process["net_mib"], 4.0);
        assert_eq!(stats.alloc_counts(), [100, 200, 300, 400, 1000]);
    }

    #[test]
    fn one_frame_has_counts_but_no_rate() {
        let mut stats = FrameStats::default();
        stats.record_allocs(counts(5, 64, 5, 64), counts(9, 99, 9, 99), Instant::now());
        let alloc = stats.alloc_summary();
        assert_eq!(alloc["window_thread"]["allocs_per_frame"]["max"], 5.0);
        assert!(alloc["process"]["allocs_per_s"].is_null());
        assert!(FrameStats::default().alloc_summary().is_null());
    }

    #[test]
    fn the_summary_has_alloc_only_when_the_game_counts() {
        let mut stats = FrameStats::default();
        stats.record(10.0);
        stats.record_allocs(counts(5, 64, 5, 64), Counts::default(), Instant::now());
        assert_eq!(stats.summary()["alloc"].is_null(), !ON);
        stats.reset();
        assert!(stats.alloc_counts().is_empty() && stats.alloc_summary().is_null());
    }
}

/// Frame durations since the last reset, summarized like the Java recorder,
/// with the CPU part of each frame and GPU times from timestamp queries.
#[derive(Default)]
pub struct FrameStats {
    millis: Vec<f32>,
    cpu: Vec<f32>,
    gpu: Vec<f32>,
    /// Milliseconds per frame phase (`PHASES`), one entry per rendered frame.
    phases: Vec<[f32; PHASES.len()]>,
    static_snapshot_rebuilds: u64,
    static_snapshot_bytes_built: u64,
    static_bytes_uploaded: u64,
    static_entities_drawn: u64,
    dynamic_entities_drawn: u64,
    /// Window-thread allocations and bytes of each rendered frame (`alloc-count` builds).
    allocs: Vec<u32>,
    alloc_bytes: Vec<u64>,
    /// Window-thread frees summed over the frames in `allocs`.
    alloc_frees: u64,
    /// When the first and the last frame since the reset were recorded.
    alloc_span: Option<(Instant, Instant)>,
    /// All threads' counts over the frames after the first, the time base of the rates.
    alloc_process: Counts,
}

/// The parts of a frame's CPU time: world streaming and uploads, game ticks,
/// building the frame's geometry and HUD, and the renderer's own work.
pub const PHASES: [&str; 4] = ["update", "tick", "prepare", "render"];

fn percentiles(values: &[f32]) -> serde_json::Value {
    let mut sorted = values.to_vec();
    sorted.sort_by(f32::total_cmp);
    let n = sorted.len();
    if n == 0 {
        return serde_json::Value::Null;
    }
    let total: f64 = sorted.iter().map(|&m| f64::from(m)).sum();
    let percentile = |p: f64| sorted[((n as f64 * p).ceil() as usize).clamp(1, n) - 1];
    serde_json::json!({
        "avg_ms": total / n as f64,
        "p50_ms": percentile(0.5),
        "p95_ms": percentile(0.95),
        "p99_ms": percentile(0.99),
        "max_ms": sorted[n - 1],
    })
}

impl FrameStats {
    const LIMIT: usize = 1 << 20;
    pub fn record(&mut self, millis: f32) {
        if self.millis.len() < Self::LIMIT {
            self.millis.push(millis);
        }
    }
    /// The frame's own work: its duration minus waits for the GPU, the
    /// display and the frame limiter.
    pub fn record_cpu(&mut self, millis: f32) {
        if self.cpu.len() < Self::LIMIT {
            self.cpu.push(millis);
        }
    }
    pub fn record_phases(&mut self, millis: [f32; PHASES.len()]) {
        if self.phases.len() < Self::LIMIT {
            self.phases.push(millis);
        }
    }
    /// Average milliseconds per phase over the frames whose CPU time is at
    /// least `min_cpu` (all frames for 0): where the slow frames go.
    fn phase_average(&self, min_cpu: f32) -> serde_json::Value {
        let mut sums = [0.0f64; PHASES.len()];
        let mut n = 0;
        for (i, phases) in self.phases.iter().enumerate() {
            if self.cpu.get(i).is_some_and(|&c| c >= min_cpu) {
                for (sum, m) in sums.iter_mut().zip(phases) {
                    *sum += f64::from(*m);
                }
                n += 1;
            }
        }
        PHASES
            .iter()
            .zip(sums)
            .map(|(name, sum)| (name.to_string(), (sum / f64::from(n.max(1))).into()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }
    pub fn record_gpu(&mut self, millis: &[f32]) {
        if self.gpu.len() < Self::LIMIT {
            self.gpu.extend_from_slice(millis);
        }
    }
    /// Block-entity cache counters for the frame just rendered.
    pub fn record_block_entities(&mut self, stats: StaticCacheFrameStats) {
        self.static_snapshot_rebuilds += stats.snapshot_rebuilds;
        self.static_snapshot_bytes_built += stats.snapshot_bytes_built;
        self.static_bytes_uploaded += stats.static_bytes_uploaded;
        self.static_entities_drawn += stats.static_entities_drawn;
        self.dynamic_entities_drawn += stats.dynamic_entities_drawn;
    }
    /// Adds every frame's time (`frame_ms`, `cpu_ms`, `gpu_ms`) to a summary.
    pub fn add_series(&self, summary: &mut serde_json::Value) {
        summary["frame_ms"] = self.millis.clone().into();
        summary["cpu_ms"] = self.cpu.clone().into();
        summary["gpu_ms"] = self.gpu.clone().into();
    }
    /// One frame's allocations: this thread's since the last frame, all threads' since then.
    pub fn record_allocs(&mut self, window: Counts, process: Counts, now: Instant) {
        if self.allocs.len() < Self::LIMIT {
            self.allocs
                .push(u32::try_from(window.allocs).unwrap_or(u32::MAX));
            self.alloc_bytes.push(window.bytes);
            self.alloc_frees += window.frees;
        }
        match &mut self.alloc_span {
            None => self.alloc_span = Some((now, now)),
            Some((_, last)) => {
                *last = now;
                let sum = &mut self.alloc_process;
                sum.allocs += process.allocs;
                sum.bytes += process.bytes;
                sum.frees += process.frees;
                sum.freed += process.freed;
            }
        }
    }
    /// Window-thread allocations of every recorded frame, in order.
    pub fn alloc_counts(&self) -> &[u32] {
        &self.allocs
    }
    /// Window-thread bytes allocated in every recorded frame, in order.
    pub fn alloc_bytes(&self) -> &[u64] {
        &self.alloc_bytes
    }
    /// The `alloc` object of [`summary`](Self::summary), `null` before a frame was recorded.
    fn alloc_summary(&self) -> serde_json::Value {
        let n = self.allocs.len();
        if n == 0 {
            return serde_json::Value::Null;
        }
        let round = |v: f64| (v * 10.0).round() / 10.0;
        let stats = |mut values: Vec<f64>| {
            values.sort_by(f64::total_cmp);
            let pick = |p: f64| values[((n as f64 * p).ceil() as usize).clamp(1, n) - 1];
            serde_json::json!({
                "avg": round(values.iter().sum::<f64>() / n as f64),
                "p50": round(pick(0.5)),
                "p95": round(pick(0.95)),
                "max": round(values[n - 1]),
            })
        };
        let per_second =
            |amount: u64, seconds: f64| (seconds > 0.0).then(|| round(amount as f64 / seconds));
        let seconds = self.alloc_span.map_or(0.0, |(first, last)| {
            last.duration_since(first).as_secs_f64()
        });
        let mib = |bytes: u64| bytes as f64 / 1048576.0;
        let process = &self.alloc_process;
        serde_json::json!({
            "window_thread": {
                "allocs_per_frame": stats(self.allocs.iter().map(|&a| f64::from(a)).collect()),
                "kib_per_frame": stats(self.alloc_bytes.iter().map(|&b| b as f64 / 1024.0).collect()),
                "frees_per_frame_avg": round(self.alloc_frees as f64 / n as f64),
            },
            "process": {
                "allocs_per_s": per_second(process.allocs, seconds),
                "mib_per_s": (seconds > 0.0).then(|| round(mib(process.bytes) / seconds)),
                "frees_per_s": per_second(process.frees, seconds),
                "net_mib": round(mib(process.bytes) - mib(process.freed)),
            },
        })
    }
    pub fn reset(&mut self) {
        self.millis.clear();
        self.cpu.clear();
        self.gpu.clear();
        self.phases.clear();
        self.static_snapshot_rebuilds = 0;
        self.static_snapshot_bytes_built = 0;
        self.static_bytes_uploaded = 0;
        self.static_entities_drawn = 0;
        self.dynamic_entities_drawn = 0;
        self.allocs.clear();
        self.alloc_bytes.clear();
        self.alloc_frees = 0;
        self.alloc_span = None;
        self.alloc_process = Counts::default();
    }
    pub fn summary(&self) -> serde_json::Value {
        let mut sorted = self.millis.clone();
        sorted.sort_by(f32::total_cmp);
        let n = sorted.len();
        if n == 0 {
            return serde_json::json!({ "frames": 0 });
        }
        let total: f64 = sorted.iter().map(|&m| f64::from(m)).sum();
        let percentile = |p: f64| sorted[((n as f64 * p).ceil() as usize).clamp(1, n) - 1];
        // Average frame time of the slowest 1% (0.1%) of frames, as frames per second.
        let low = |per: usize| {
            let slowest = n.div_ceil(per);
            let slow: f64 = sorted[n - slowest..]
                .iter()
                .map(|&m| f64::from(m))
                .sum::<f64>()
                / slowest as f64;
            1000.0 / slow
        };
        // Where the slowest 1% of frames by CPU time go.
        let slow_phases = {
            let mut cpu = self.cpu.clone();
            cpu.sort_by(f32::total_cmp);
            let p99 = cpu
                .get(cpu.len().saturating_sub(cpu.len().div_ceil(100)))
                .copied();
            p99.map_or(serde_json::Value::Null, |p| self.phase_average(p))
        };
        serde_json::json!({
            "frames": n,
            "seconds": total / 1000.0,
            "avg_fps": n as f64 * 1000.0 / total,
            "low_1pct_fps": low(100),
            "low_01pct_fps": low(1000),
            "p50_ms": percentile(0.5),
            "p95_ms": percentile(0.95),
            "p99_ms": percentile(0.99),
            "max_ms": sorted[n - 1],
            "cpu": percentiles(&self.cpu),
            "gpu": percentiles(&self.gpu),
            "phases_avg_ms": self.phase_average(0.0),
            "slow_phases_avg_ms": slow_phases,
            "static_snapshot_rebuilds": self.static_snapshot_rebuilds,
            "static_snapshot_bytes_built": self.static_snapshot_bytes_built,
            "static_bytes_uploaded": self.static_bytes_uploaded,
            "static_entities_drawn": self.static_entities_drawn,
            "dynamic_entities_drawn": self.dynamic_entities_drawn,
            "static_entities_drawn_avg_per_frame": self.static_entities_drawn as f64 / n as f64,
            "dynamic_entities_drawn_avg_per_frame": self.dynamic_entities_drawn as f64 / n as f64,
            "alloc": if ON { self.alloc_summary() } else { serde_json::Value::Null },
        })
    }
}
