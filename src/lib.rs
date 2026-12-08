//! hermes-ensure: idempotent supervisor for a handful of local helper services.
//!
//! * `hermes-ensure ensure` (default): start each helper whose health URL does not answer, start the
//!   tunnel keeper, and start the job worker unless one already holds its lock (was `ensure-services.sh`).
//! * `hermes-ensure keeper`: keep an SSH port-forward alive; one instance only (flock), check every
//!   30 s, restart `ssh` when the port does not answer, 60 s back-off after a failed start
//!   (was `ollama-tunnel-keeper.sh`).
//!
//! Defaults reproduce the Bash scripts exactly. Environment overrides: `HERMES_BOX` (base dir,
//! `/workspace/hermes-box`), `HERMES_ENSURE_PORTS` (`31520,31521,31522`), `HERMES_TUNNEL_PORT`
//! (`11535`), `HERMES_KEEPER_SCALE` (multiplies every keeper sleep, `1`), and replacement commands
//! (whitespace separated) `HERMES_ENSURE_PROXY_CMD`, `HERMES_ENSURE_THROTTLE_CMD`,
//! `HERMES_ENSURE_SHIM_CMD`, `HERMES_ENSURE_KEEPER_CMD`, `HERMES_ENSURE_WORKER_CMD`.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::raw::{c_char, c_int};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

extern "C" {
    fn flock(fd: c_int, op: c_int) -> c_int;
    fn setsid() -> c_int;
    fn signal(signum: c_int, handler: usize) -> usize;
    fn access(path: *const c_char, mode: c_int) -> c_int;
    fn time(t: *mut i64) -> i64;
    fn localtime_r(t: *const i64, out: *mut [c_int; 16]) -> *mut [c_int; 16];
}
const LOCK_EX: c_int = 2;
const LOCK_NB: c_int = 4;
const X_OK: c_int = 1;
const SIG_IGN: usize = 1;

fn env_or(k: &str, d: &str) -> String {
    std::env::var(k).unwrap_or_else(|_| d.to_string())
}

/// `curl -s -m SECS -o /dev/null URL` succeeded: some HTTP response arrived in time.
pub fn http_up(host: &str, port: u16, path: &str, secs: u64) -> bool {
    let deadline = Instant::now() + Duration::from_secs(secs);
    let Some(addr) = (host, port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
    else {
        return false;
    };
    let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(secs)) else {
        return false;
    };
    let req = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nUser-Agent: hermes-ensure\r\nAccept: */*\r\nConnection: close\r\n\r\n");
    if s.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 5];
    let mut got = 0;
    while got < 5 {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let _ = s.set_read_timeout(Some(left));
        match s.read(&mut buf[got..]) {
            Ok(0) | Err(_) => return false,
            Ok(n) => got += n,
        }
    }
    if &buf != b"HTTP/" {
        return false;
    }
    // like curl, read the whole response (bounded) so the server never sees a reset
    let mut sink = [0u8; 4096];
    let mut total = 0usize;
    while total < (1 << 20) {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return false;
        }
        let _ = s.set_read_timeout(Some(left));
        match s.read(&mut sink) {
            Ok(0) => return true,
            Ok(n) => total += n,
            Err(_) => return false,
        }
    }
    true
}

/// `(setsid nohup nice -n N PROG... [>>LOG] 2>&1 [< /dev/null] &)`: start detached, do not wait.
fn spawn_detached(nice: i32, argv: &[String], out: Option<File>) {
    let mut c = Command::new("nice");
    c.args(["-n", &nice.to_string()]).args(argv);
    c.stdin(Stdio::null());
    match out {
        Some(f) => {
            let g = f.try_clone().ok();
            c.stdout(f);
            c.stderr(g.map_or_else(Stdio::null, Stdio::from));
        }
        None => {
            c.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    unsafe {
        c.pre_exec(|| {
            setsid();
            // nohup + a non-interactive shell's background jobs: HUP, INT and QUIT are ignored
            signal(1, SIG_IGN);
            signal(2, SIG_IGN);
            signal(3, SIG_IGN);
            Ok(())
        });
    }
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

fn split_cmd(env: &str, default: Vec<String>) -> Vec<String> {
    match std::env::var(env) {
        Ok(v) if !v.trim().is_empty() => v.split_whitespace().map(String::from).collect(),
        _ => default,
    }
}

fn base() -> String {
    env_or("HERMES_BOX", "/workspace/hermes-box")
}

fn ports() -> Vec<u16> {
    env_or("HERMES_ENSURE_PORTS", "31520,31521,31522")
        .split(',')
        .filter_map(|p| p.trim().parse().ok())
        .collect()
}

fn executable(path: &str) -> bool {
    let Ok(c) = std::ffi::CString::new(path) else {
        return false;
    };
    unsafe { access(c.as_ptr(), X_OK) == 0 }
}

/// ensure-services.sh
pub fn ensure() -> i32 {
    let h = base();
    let ports = ports();
    let py = |script: &str| vec!["python3".to_string(), format!("{h}/bin/{script}")];
    let p = |i: usize| ports.get(i).copied().unwrap_or(0);
    if !http_up("127.0.0.1", p(0), "/ovh/v1/models", 3) {
        spawn_detached(
            10,
            &split_cmd("HERMES_ENSURE_PROXY_CMD", py("keyless-proxy.py")),
            None,
        );
    }
    if !http_up("127.0.0.1", p(1), "/health", 3) {
        spawn_detached(
            10,
            &split_cmd("HERMES_ENSURE_THROTTLE_CMD", py("ovh-research-throttle.py")),
            None,
        );
    }
    if !http_up("127.0.0.1", p(2), "/health", 3) {
        spawn_detached(
            10,
            &split_cmd("HERMES_ENSURE_SHIM_CMD", py("ovh-research-shim.py")),
            None,
        );
    }
    spawn_detached(
        10,
        &split_cmd(
            "HERMES_ENSURE_KEEPER_CMD",
            vec![format!("{h}/bin/ollama-tunnel-keeper.sh")],
        ),
        None,
    );
    let worker = format!("{h}/bin/hjob-worker.sh");
    if executable(&worker) {
        // flock(1) opens O_RDONLY|O_CREAT
        let free = OpenOptions::new()
            .read(true)
            .custom_flags(0o100)
            .open(format!("{h}/jobs/.worker.lock"))
            .is_ok_and(|f| unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0);
        if free {
            if let Ok(log) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(format!("{h}/logs/worker.log"))
            {
                spawn_detached(
                    15,
                    &split_cmd("HERMES_ENSURE_WORKER_CMD", vec![worker]),
                    Some(log),
                );
            }
        }
    }
    0
}

/// `date '+%F %T'` in local time
fn stamp() -> String {
    let mut t = 0i64;
    unsafe { time(&mut t) };
    let mut tm = [0 as c_int; 16];
    unsafe { localtime_r(&t, &mut tm) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        tm[5] + 1900,
        tm[4] + 1,
        tm[3],
        tm[2],
        tm[1],
        tm[0]
    )
}

/// `pkill -f 'ssh .*-L 127.0.0.1:PORT:localhost:11434'`
fn pkill_tunnel(port: &str) {
    let want = format!("-L 127.0.0.1:{port}:localhost:11434");
    let me = std::process::id();
    let Ok(rd) = fs::read_dir("/proc") else {
        return;
    };
    for e in rd.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == me {
            continue;
        }
        let Ok(raw) = fs::read(format!("/proc/{pid}/cmdline")) else {
            continue;
        };
        let cmd: String = String::from_utf8_lossy(&raw)
            .trim_end_matches('\0')
            .replace('\0', " ");
        if let Some(i) = cmd.find("ssh ") {
            if cmd[i + 4..].contains(&want) {
                let _ = Command::new("kill").arg(pid.to_string()).status();
            }
        }
    }
}

fn nap(secs: f64, scale: f64) {
    std::thread::sleep(Duration::from_secs_f64(secs * scale));
}

/// ollama-tunnel-keeper.sh
pub fn keeper() -> i32 {
    let h = base();
    let port = env_or("HERMES_TUNNEL_PORT", "11535");
    let scale: f64 = env_or("HERMES_KEEPER_SCALE", "1").parse().unwrap_or(1.0);
    let logp = format!("{h}/logs/ollama-tunnel.log");
    let lockf = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(format!("{h}/logs/.tunnel-keeper.lock"));
    match &lockf {
        Ok(f) if unsafe { flock(f.as_raw_fd(), LOCK_EX | LOCK_NB) } == 0 => {}
        _ => return 0,
    }
    let log = |msg: &str| {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&logp) {
            let _ = writeln!(f, "{} keeper: {msg}", stamp());
        }
    };
    let up = || http_up("127.0.0.1", port.parse().unwrap_or(0), "/api/tags", 5);
    loop {
        if !up() {
            pkill_tunnel(&port);
            nap(1.0, scale);
            log("tunnel down, starting ssh");
            let out = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&logp)
                .ok();
            let fwd = format!("127.0.0.1:{port}:localhost:11434");
            let argv: Vec<String> = [
                "ssh",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=15",
                "-o",
                "ExitOnForwardFailure=yes",
                "-o",
                "ServerAliveInterval=15",
                "-o",
                "ServerAliveCountMax=4",
                "-o",
                "TCPKeepAlive=yes",
                "-N",
                "-L",
                &fwd,
                "mail",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            spawn_ssh(&argv, out);
            nap(8.0, scale);
            if up() {
                log("tunnel up");
            } else {
                log("start failed, backoff 60s");
                nap(60.0, scale);
            }
        }
        nap(30.0, scale);
    }
}

/// `setsid nohup ssh ... >>LOG 2>&1 < /dev/null &` (no nice)
fn spawn_ssh(argv: &[String], out: Option<File>) {
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]).stdin(Stdio::null());
    if let Some(f) = out {
        let g = f.try_clone().ok();
        c.stdout(f);
        c.stderr(g.map_or_else(Stdio::null, Stdio::from));
    }
    unsafe {
        c.pre_exec(|| {
            setsid();
            signal(1, SIG_IGN);
            signal(2, SIG_IGN);
            signal(3, SIG_IGN);
            Ok(())
        });
    }
    if let Ok(mut child) = c.spawn() {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

pub fn run(args: &[String]) -> i32 {
    match args.first().map(String::as_str) {
        None | Some("ensure") => ensure(),
        Some("keeper") => keeper(),
        Some(_) => {
            eprintln!("usage: hermes-ensure [ensure|keeper]");
            64
        }
    }
}
