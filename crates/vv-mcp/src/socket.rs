//! Attach mode: the editor serves MCP on a local socket (a named pipe on
//! Windows), and `vv-app mcp --attach` pipes a client's stdio to it. Only the
//! user can open the socket; there is no network port.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::io::{AsyncRead, AsyncWrite};

use crate::McpHandle;

/// Where the editors put their sockets, one per process.
pub fn socket_dir() -> PathBuf {
    if cfg!(windows) {
        return PathBuf::from(r"\\.\pipe\");
    }
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        Some(runtime) => PathBuf::from(runtime).join("venturi"),
        None => std::env::temp_dir().join(format!(
            "venturi-{}",
            std::env::var("USER").unwrap_or_default()
        )),
    }
}

fn socket_name(pid: u32) -> String {
    format!("mcp-{pid}.sock")
}

/// Pipes share one namespace: the SID keeps other users' editors apart,
/// even when a local and a domain account share a user name.
#[cfg(windows)]
fn pipe_prefix() -> std::io::Result<String> {
    let sid = crate::pipe_security::current_user_sid()?;
    Ok(format!("venturi-{sid}-"))
}

/// The pipes of this user's editors, by pid: a pipe goes away with its process.
#[cfg(windows)]
pub fn live_sockets(dir: &Path) -> Vec<(u32, PathBuf)> {
    let Ok(prefix) = pipe_prefix() else {
        return Vec::new();
    };
    live_pipes(dir, &prefix)
}

#[cfg(windows)]
fn live_pipes(dir: &Path, prefix: &str) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut live: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let pid = pid_of(Path::new(name.to_str()?.strip_prefix(prefix)?))?;
            Some((pid, dir.join(name)))
        })
        .collect();
    live.sort();
    live
}

fn pid_of(path: &Path) -> Option<u32> {
    path.file_name()?
        .to_str()?
        .strip_prefix("mcp-")?
        .strip_suffix(".sock")?
        .parse()
        .ok()
}

/// The sockets in `dir` with an editor behind them, by pid. The others are
/// left over by crashed editors and get removed.
#[cfg(unix)]
pub fn live_sockets(dir: &Path) -> Vec<(u32, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut live: Vec<(u32, PathBuf)> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter_map(|path| Some((pid_of(&path)?, path)))
        .filter(|(_, path)| {
            let alive = std::os::unix::net::UnixStream::connect(path).is_ok();
            if !alive {
                let _ = std::fs::remove_file(path);
            }
            alive
        })
        .collect();
    live.sort();
    live
}

/// MCP served on a socket until dropped; every connection is a client
/// session feeding the same `McpHandle`.
pub struct SocketServer {
    path: PathBuf,
    clients: Arc<AtomicUsize>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SocketServer {
    /// Serves on `socket_dir()`, named after this process.
    #[cfg(unix)]
    pub fn start(handle: McpHandle) -> std::io::Result<Self> {
        let dir = socket_dir();
        std::fs::create_dir_all(&dir)?;
        restrict(&dir, 0o700)?;
        live_sockets(&dir);
        Self::start_at(handle, dir.join(socket_name(std::process::id())))
    }

    #[cfg(unix)]
    pub fn start_at(handle: McpHandle, path: PathBuf) -> std::io::Result<Self> {
        let _ = std::fs::remove_file(&path);
        let listener = std::os::unix::net::UnixListener::bind(&path)?;
        restrict(&path, 0o600)?;
        listener.set_nonblocking(true)?;
        serve(path, new_runtime()?, listener, handle, accept)
    }

    #[cfg(windows)]
    pub fn start(handle: McpHandle) -> std::io::Result<Self> {
        let name = format!("{}{}", pipe_prefix()?, socket_name(std::process::id()));
        Self::start_at(handle, socket_dir().join(name))
    }

    #[cfg(windows)]
    pub fn start_at(handle: McpHandle, path: PathBuf) -> std::io::Result<Self> {
        let runtime = new_runtime()?;
        // A pipe registers with the runtime that creates it.
        let first = {
            let _context = runtime.enter();
            pipe_instance(&path, true)?
        };
        let accept_path = path.clone();
        serve(
            path,
            runtime,
            first,
            handle,
            move |first, handle, clients, stop| accept(first, accept_path, handle, clients, stop),
        )
    }

    #[cfg(not(any(unix, windows)))]
    pub fn start(_handle: McpHandle) -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "attaching to the editor is not supported on this system yet",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// MCP clients connected right now.
    pub fn clients(&self) -> usize {
        self.clients.load(Ordering::Relaxed)
    }
}

impl Drop for SocketServer {
    fn drop(&mut self) {
        if let Some(shutdown) = self.shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.path);
    }
}

fn new_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
}

/// Runs `accept` on a thread of its own until the server is dropped.
fn serve<L, F>(
    path: PathBuf,
    runtime: tokio::runtime::Runtime,
    listener: L,
    handle: McpHandle,
    accept: impl FnOnce(L, McpHandle, Arc<AtomicUsize>, tokio::sync::oneshot::Receiver<()>) -> F
    + Send
    + 'static,
) -> std::io::Result<SocketServer>
where
    L: Send + 'static,
    F: Future<Output = ()>,
{
    let clients = Arc::new(AtomicUsize::new(0));
    let (shutdown, stop) = tokio::sync::oneshot::channel();
    let thread = std::thread::spawn({
        let clients = clients.clone();
        move || runtime.block_on(accept(listener, handle, clients, stop))
    });
    Ok(SocketServer {
        path,
        clients,
        shutdown: Some(shutdown),
        thread: Some(thread),
    })
}

#[cfg(unix)]
fn restrict(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// Serves one MCP client on `stream` until it disconnects.
fn spawn_session<S>(stream: S, handle: McpHandle, clients: Arc<AtomicUsize>)
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    use rmcp::ServiceExt;
    let server = crate::VenturiServer::new(handle.clone());
    clients.fetch_add(1, Ordering::Relaxed);
    handle.notify();
    tokio::spawn(async move {
        if let Ok(service) = server.serve(stream).await {
            let _ = service.waiting().await;
        }
        clients.fetch_sub(1, Ordering::Relaxed);
        handle.notify();
    });
}

#[cfg(unix)]
async fn accept_or_stop<T>(
    mut next: impl AsyncFnMut() -> std::io::Result<T>,
    stop: &mut tokio::sync::oneshot::Receiver<()>,
) -> Option<T> {
    loop {
        tokio::select! {
            _ = &mut *stop => return None,
            result = next() => if let Ok(stream) = result { return Some(stream); },
        }
        // Out of file descriptors, accept fails again at once.
        tokio::select! {
            _ = &mut *stop => return None,
            _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
        }
    }
}

#[cfg(unix)]
async fn accept(
    listener: std::os::unix::net::UnixListener,
    handle: McpHandle,
    clients: Arc<AtomicUsize>,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    let Ok(listener) = tokio::net::UnixListener::from_std(listener) else {
        return;
    };
    loop {
        let Some((stream, _)) = accept_or_stop(|| listener.accept(), &mut stop).await else {
            return;
        };
        spawn_session(stream, handle.clone(), clients.clone());
    }
}

#[cfg(windows)]
fn pipe_instance(
    path: &Path,
    first: bool,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeServer> {
    let mut security = crate::pipe_security::OwnerOnly::new()?;
    let mut options = tokio::net::windows::named_pipe::ServerOptions::new();
    // Another process must not be serving under this editor's name.
    options
        .first_pipe_instance(first)
        .reject_remote_clients(true);
    // SAFETY: valid security attributes, read during the call only.
    unsafe { options.create_with_security_attributes_raw(path, security.as_raw()) }
}

/// A new pipe instance, retried until it works: one failed creation must not
/// end the accept loop.
#[cfg(windows)]
async fn next_instance(path: &Path) -> tokio::net::windows::named_pipe::NamedPipeServer {
    let mut delay = std::time::Duration::from_millis(100);
    let mut reported = false;
    loop {
        match pipe_instance(path, false) {
            Ok(server) => return server,
            Err(e) => {
                if !reported {
                    eprintln!("MCP pipe server: no new instance, retrying: {e}");
                    reported = true;
                }
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(std::time::Duration::from_secs(5));
            }
        }
    }
}

#[cfg(windows)]
async fn accept(
    mut listener: tokio::net::windows::named_pipe::NamedPipeServer,
    path: PathBuf,
    handle: McpHandle,
    clients: Arc<AtomicUsize>,
    mut stop: tokio::sync::oneshot::Receiver<()>,
) {
    loop {
        let connected = tokio::select! {
            _ = &mut stop => return,
            connected = listener.connect() => connected,
        };
        // The next client needs a fresh instance; meanwhile the old one stays
        // alive in `listener`, keeping the pipe name taken.
        let next = tokio::select! {
            _ = &mut stop => return,
            next = next_instance(&path) => next,
        };
        let stream = std::mem::replace(&mut listener, next);
        // After a failed connect the instance may be unusable: drop it.
        if connected.is_ok() {
            spawn_session(stream, handle.clone(), clients.clone());
        }
    }
}

/// The socket `--attach` connects to: the one of `pid`, else the only one.
#[cfg(any(unix, windows))]
fn choose(pid: Option<u32>, live: &[(u32, PathBuf)]) -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    match (pid, live) {
        (Some(pid), _) => live
            .iter()
            .find(|(p, _)| *p == pid)
            .map(|(_, path)| path.clone())
            .ok_or_else(|| {
                Error::new(
                    ErrorKind::NotFound,
                    format!("no Venturi window with pid {pid} is serving MCP"),
                )
            }),
        (None, [(_, path)]) => Ok(path.clone()),
        (None, []) => Err(Error::new(
            ErrorKind::NotFound,
            "no Venturi window is serving MCP: enable it in Settings > Integrations, \
             or start Venturi with --mcp",
        )),
        (None, several) => {
            let pids: Vec<String> = several.iter().map(|(pid, _)| pid.to_string()).collect();
            Err(Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "several Venturi windows serve MCP (pids {}): choose one with --pid",
                    pids.join(", ")
                ),
            ))
        }
    }
}

/// `vv-app mcp --attach [--pid N]`: connects stdin/stdout to the socket of
/// a running editor, until either side closes.
#[cfg(any(unix, windows))]
pub fn bridge_stdio(pid: Option<u32>) -> std::io::Result<()> {
    let live = live_sockets(&socket_dir());
    let path = choose(pid, &live)?;
    let server_pid = live
        .iter()
        .find_map(|(p_pid, p)| (*p == path).then_some(*p_pid))
        .expect("chosen among the live sockets");
    let runtime = new_runtime()?;
    let result = runtime.block_on(async {
        let socket = connect(&path, server_pid).await?;
        bridge(socket, tokio::io::stdin(), tokio::io::stdout()).await
    });
    // Stdin's reader thread would otherwise hold a plain drop forever.
    runtime.shutdown_background();
    result
}

#[cfg(not(any(unix, windows)))]
pub fn bridge_stdio(_pid: Option<u32>) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "attaching to the editor is not supported on this system yet",
    ))
}

#[cfg(unix)]
async fn connect(path: &Path, _server_pid: u32) -> std::io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(path).await
}

#[cfg(windows)]
async fn connect(
    path: &Path,
    server_pid: u32,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use windows_sys::Win32::Foundation::ERROR_PIPE_BUSY;
    let mut attempts = 0;
    let pipe = loop {
        match tokio::net::windows::named_pipe::ClientOptions::new().open(path) {
            // Every instance is taken until the server creates the next one.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && attempts < 50 => {
                attempts += 1;
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            result => break result?,
        }
    };
    crate::pipe_security::check_server(&pipe, server_pid)?;
    Ok(pipe)
}

#[cfg(unix)]
async fn bridge(
    socket: tokio::net::UnixStream,
    mut input: impl AsyncRead + Unpin + Send + 'static,
    mut output: impl AsyncWrite + Unpin,
) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;
    let (mut from_socket, mut to_socket) = tokio::io::split(socket);
    // A Unix socket can half-close, so replies still in flight after the
    // input ends are delivered; the editor closing ends the bridge anyway.
    tokio::spawn(async move {
        let _ = pump(&mut input, &mut to_socket).await;
        let _ = to_socket.shutdown().await;
    });
    pump(&mut from_socket, &mut output).await
}

#[cfg(windows)]
async fn bridge(
    pipe: tokio::net::windows::named_pipe::NamedPipeClient,
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> std::io::Result<()> {
    let (mut from_pipe, mut to_pipe) = tokio::io::split(pipe);
    // A pipe has no half-close: the end of the input ends the bridge.
    tokio::select! {
        _ = pump(&mut input, &mut to_pipe) => Ok(()),
        done = pump(&mut from_pipe, &mut output) => done,
    }
}

/// Forwards each read as soon as it arrives. An explicit loop rather than
/// `io::copy`, which may splice and hold replies back.
#[cfg(any(unix, windows))]
async fn pump(
    from: &mut (impl AsyncRead + Unpin),
    to: &mut (impl AsyncWrite + Unpin),
) -> std::io::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match from.read(&mut buffer).await {
            Ok(0) => return Ok(()),
            // A pipe closed by its other end reads as an error, not as 0 bytes.
            Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => return Ok(()),
            Ok(n) => {
                to.write_all(&buffer[..n]).await?;
                to.flush().await?;
            }
            Err(e) => return Err(e),
        }
    }
}

#[cfg(all(test, unix))]
#[path = "tests/socket.rs"]
mod tests;

#[cfg(all(test, windows))]
#[path = "tests/socket_windows.rs"]
mod tests;
