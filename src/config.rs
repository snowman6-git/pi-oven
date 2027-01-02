use clap::{CommandFactory, FromArgMatches, Parser};
use std::{net::IpAddr, path::PathBuf};

#[derive(Parser, Clone, Debug)]
#[command(
    name = "pi-oven",
    version,
    about = "A web UI server for the pi coding agent, for browsers and the desktop app",
    after_help = "\
Examples:
  pi-oven                              this PC only (http://127.0.0.1:4141)
  pi-oven --lan                        other devices on the network too (makes and prints a token)
  pi-oven --lan --password-file ~/pw   sign in with a password (first line of the file)
  pi-oven --lan --token-file ~/token   sign in with a token you choose

Opened to others, pi can run commands on this PC: keep it behind a VPN or an HTTPS reverse proxy.
Tokens and passwords given as options show up in `ps`; prefer the environment variables or the -file options."
)]
pub struct Config {
    /// Address to listen on. Off loopback (127.0.0.1) a token or a password is required (a token is made if neither is given).
    #[arg(long, env = "PI_OVEN_HOST", default_value = "127.0.0.1", help_heading = "Server")]
    pub host: IpAddr,

    /// Open to other devices too (same as --host 0.0.0.0).
    #[arg(long, conflicts_with = "host", help_heading = "Server")]
    pub lan: bool,

    /// Port.
    #[arg(long, env = "PI_OVEN_PORT", default_value_t = 4141, help_heading = "Server")]
    pub port: u16,

    /// Access token (12+ characters: letters, digits, symbols). Add it to the address as #token=….
    #[arg(long, env = "PI_OVEN_TOKEN", help_heading = "Access")]
    pub token: Option<String>,

    /// Read the token from a file (first line).
    #[arg(long, env = "PI_OVEN_TOKEN_FILE", value_name = "FILE", help_heading = "Access")]
    pub token_file: Option<PathBuf>,

    /// Password (8+ characters, no spaces), typed on the sign-in page. With a token too, either works.
    #[arg(long, alias = "passwd", env = "PI_OVEN_PASSWORD", help_heading = "Access")]
    pub password: Option<String>,

    /// Read the password from a file (first line).
    #[arg(long, alias = "passwd-file", env = "PI_OVEN_PASSWORD_FILE", value_name = "FILE", help_heading = "Access")]
    pub password_file: Option<PathBuf>,

    /// Behind a reverse proxy: count failed sign-ins per client (last X-Forwarded-For address). Only when the proxy appends the client IP itself.
    #[arg(long, help_heading = "Access")]
    pub trust_proxy: bool,

    /// Another browser origin allowed to call this server's API (repeatable). e.g. https://pi.example.com
    #[arg(long = "allow-origin", value_name = "ORIGIN", help_heading = "Access")]
    pub allow_origins: Vec<String>,

    /// The pi program to run.
    #[arg(long, env = "PI_OVEN_PI_BIN", default_value = "pi", help_heading = "pi")]
    pub pi_bin: String,

    /// An argument for every `pi --mode rpc` process (repeatable). e.g. --pi-arg=--approve
    #[arg(long = "pi-arg", allow_hyphen_values = true, value_name = "ARG", help_heading = "pi")]
    pub pi_args: Vec<String>,

    /// Work only in this folder and below: browsing, new folders, starting pi, and which sessions are shown.
    #[arg(long, env = "PI_OVEN_ROOT", value_name = "DIR", help_heading = "pi")]
    pub root: Option<PathBuf>,

    /// Where pi keeps sessions. Default: $PI_CODING_AGENT_SESSION_DIR, then $PI_CODING_AGENT_DIR/sessions, then ~/.pi/agent/sessions
    #[arg(long, env = "PI_OVEN_SESSIONS_DIR", value_name = "DIR", help_heading = "pi")]
    pub sessions_dir: Option<PathBuf>,

    /// Turn off the built-in permission extension (no auto/manual switch).
    #[arg(long, help_heading = "pi")]
    pub no_permission_ext: bool,

    #[arg(skip)]
    pub extension_path: Option<PathBuf>,

    #[arg(skip)]
    pub retry_extension_path: Option<PathBuf>,

    #[arg(skip)]
    pub limits_extension_path: Option<PathBuf>,

    #[arg(skip)]
    pub compact_extension_path: Option<PathBuf>,

    #[arg(skip)]
    pub agents_extension_path: Option<PathBuf>,
}

/// The command line in the terminal's language: Korean help on a Korean locale, English otherwise.
pub fn parse_args() -> Config {
    let mut cmd = Config::command();
    if crate::lang::cli_korean() {
        cmd = cmd
            .about("pi 코딩 에이전트를 브라우저와 데스크톱 앱에서 쓰는 웹 UI 서버")
            .after_help(
                "\
예시:
  pi-oven                              이 PC에서만 (http://127.0.0.1:4141)
  pi-oven --lan                        같은 네트워크의 다른 기기에서도 (토큰을 만들어 출력)
  pi-oven --lan --password-file ~/pw   비밀번호로 접속 (파일의 첫 줄)
  pi-oven --lan --token-file ~/token   토큰을 정해서 접속

외부에 열면 pi가 이 PC에서 명령을 실행할 수 있게 되므로, VPN이나 HTTPS 리버스 프록시 뒤에서 쓰세요.
토큰·비밀번호는 `ps`에 보이니 --token/--password보다 환경변수나 -file 옵션을 권합니다.",
            );
        let ko: [(&str, &str, &str); 14] = [
            ("host", "서버", "듣는 주소. 루프백(127.0.0.1)이 아니면 토큰이나 비밀번호가 꼭 필요합니다(없으면 토큰을 만듭니다)."),
            ("lan", "서버", "다른 기기에서도 접속하게 열기 (--host 0.0.0.0과 같음)."),
            ("port", "서버", "포트."),
            ("token", "접근 제어", "접속 토큰(12자 이상, 영문·숫자·기호). 주소 끝에 #token=… 으로 붙여 접속합니다."),
            ("token_file", "접근 제어", "토큰을 파일에서 읽기(첫 줄)."),
            ("password", "접근 제어", "접속 비밀번호(8자 이상, 공백 없는 영문·숫자·기호). 접속 화면에 직접 입력합니다. 토큰과 함께 쓰면 둘 다 통합니다."),
            ("password_file", "접근 제어", "비밀번호를 파일에서 읽기(첫 줄)."),
            ("trust_proxy", "접근 제어", "리버스 프록시 뒤에서 실행: 실패 횟수 제한을 접속자별(X-Forwarded-For의 마지막 주소)로 셉니다. 프록시가 이 헤더에 접속자 IP를 직접 덧붙일 때만 켜세요."),
            ("allow_origins", "접근 제어", "이 서버의 API를 호출해도 되는 다른 브라우저 출처(여러 번 가능). 예: https://pi.example.com"),
            ("pi_bin", "pi", "실행할 pi 프로그램."),
            ("pi_args", "pi", "모든 `pi --mode rpc` 프로세스에 넘길 인자(여러 번 가능). 예: --pi-arg=--approve"),
            ("root", "pi", "이 폴더와 그 아래에서만 작업: 폴더 탐색, 새 폴더, pi 시작, 보이는 세션이 여기로 제한됩니다. pi의 도구가 바깥을 읽는 것까지 막지는 않습니다."),
            ("sessions_dir", "pi", "pi가 세션을 저장하는 폴더. 기본: $PI_CODING_AGENT_SESSION_DIR, $PI_CODING_AGENT_DIR/sessions, ~/.pi/agent/sessions 순"),
            ("no_permission_ext", "pi", "내장 권한 확장을 끕니다(자동/수동 전환이 사라집니다)."),
        ];
        for (id, heading, help) in ko {
            cmd = cmd.mut_arg(id, |a| a.help_heading(heading).help(help));
        }
    }
    let matches = cmd.get_matches();
    Config::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

pub const MIN_TOKEN: usize = 12;
pub const MIN_PASSWORD: usize = 8;

fn first_line(file: &std::path::Path, what: &str) -> Result<String, String> {
    let text = std::fs::read_to_string(file).map_err(|e| tr!(format!("{what} 파일을 읽을 수 없습니다 ({}): {e}", file.display()), format!("cannot read the {what} file ({}): {e}", file.display())))?;
    Ok(text.lines().next().unwrap_or("").trim().to_owned())
}

/// Visible ASCII only: these travel in an HTTP header and in a URL, and a space or a control character in them is a typo.
fn check_secret(value: &str, what: &str, min: usize) -> Result<(), String> {
    if value.chars().count() < min {
        return Err(tr!(format!("{what}은(는) {min}자 이상이어야 합니다."), format!("the {what} must be at least {min} characters.")));
    }
    if !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(tr!(
            format!("{what}에는 공백이나 한글 같은 문자를 쓸 수 없습니다(영문·숫자·기호만)."),
            format!("the {what} may only use letters, digits and symbols (no spaces or other scripts).")
        ));
    }
    Ok(())
}

impl Config {
    pub fn listen_host(&self) -> IpAddr {
        if self.lan { IpAddr::from([0, 0, 0, 0]) } else { self.host }
    }

    /// The token and the password, from the option or its file; each checked.
    pub fn secrets(&self) -> Result<(Option<String>, Option<String>), String> {
        let pick = |direct: &Option<String>, file: &Option<PathBuf>, what: &str, min: usize| -> Result<Option<String>, String> {
            let v = match (direct, file) {
                (Some(_), Some(_)) => return Err(tr!(format!("{what}: 값과 파일을 함께 줄 수 없습니다."), format!("{what}: give the value or the file, not both."))),
                (Some(v), None) => v.clone(),
                (None, Some(f)) => first_line(f, what)?,
                (None, None) => return Ok(None),
            };
            check_secret(&v, what, min)?;
            Ok(Some(v))
        };
        let token = pick(&self.token, &self.token_file, tr!("토큰", "token"), MIN_TOKEN)?;
        let password = pick(&self.password, &self.password_file, tr!("비밀번호", "password"), MIN_PASSWORD)?;
        if let (Some(t), Some(p)) = (&token, &password) {
            if t == p {
                return Err(tr!("토큰과 비밀번호는 서로 달라야 합니다.", "the token and the password must differ.").into());
            }
        }
        Ok((token, password))
    }
}

pub fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

impl Config {
    pub fn resolved_sessions_dir(&self) -> PathBuf {
        self.sessions_dir
            .clone()
            .or_else(|| std::env::var_os("PI_CODING_AGENT_SESSION_DIR").filter(|v| !v.is_empty()).map(PathBuf::from))
            // where pi puts them when its whole folder is moved
            .or_else(|| std::env::var_os("PI_CODING_AGENT_DIR").filter(|v| !v.is_empty()).map(|d| PathBuf::from(d).join("sessions")))
            .unwrap_or_else(|| home_dir().join(".pi/agent/sessions"))
    }
}

const PERMISSION_EXT: &str = include_str!("../ext/oven-permission.ts");
const RETRY_EXT: &str = include_str!("../ext/oven-retry.ts");
const LIMITS_EXT: &str = include_str!("../ext/oven-limits.ts");
const COMPACT_EXT: &str = include_str!("../ext/oven-compact.ts");
const AGENTS_EXT: &str = include_str!("../ext/oven-agents.ts");

pub fn install_extension() -> Option<PathBuf> {
    install("oven-permission.ts", PERMISSION_EXT)
}

pub fn install_retry_extension() -> Option<PathBuf> {
    install("oven-retry.ts", RETRY_EXT)
}

pub fn install_compact_extension() -> Option<PathBuf> {
    install("oven-compact.ts", COMPACT_EXT)
}

pub fn install_limits_extension() -> Option<PathBuf> {
    install("oven-limits.ts", LIMITS_EXT)
}

pub fn install_agents_extension() -> Option<PathBuf> {
    install("oven-agents.ts", AGENTS_EXT)
}

/// pi-oven's own cache folder (`$XDG_CACHE_HOME/pi-oven`, else `~/.cache/pi-oven`).
pub fn cache_dir() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".cache"))
        .join("pi-oven")
}

/// Writes a bundled pi extension next to the user's cache so `pi --extension` can load it.
fn install(name: &str, body: &str) -> Option<PathBuf> {
    let path = cache_dir().join(name);
    if let Err(e) = atomic_write(&path, body.as_bytes(), false) {
        tracing::warn!("could not install bundled extension {name}: {e}");
        return None;
    }
    Some(path)
}

/// pi's agent config folder (`$PI_CODING_AGENT_DIR`, else `~/.pi/agent`).
pub fn agent_dir() -> PathBuf {
    std::env::var_os("PI_CODING_AGENT_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home_dir().join(".pi/agent"))
}

static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Atomically write `bytes` to `path` via a unique temp file in the same folder, then rename.
/// When `private` is true, the temp file is created with mode 0600 from the start (no world-readable window).
pub fn atomic_write(path: &std::path::Path, bytes: &[u8], private: bool) -> std::io::Result<()> {
    atomic_write_with_mode(path, bytes, None, private)
}

/// Save a `.bak` copy of `path` (if it exists) and then atomically replace `path`.
pub fn atomic_write_with_backup(
    path: &std::path::Path,
    bytes: &[u8],
    mode: Option<std::fs::Permissions>,
    private: bool,
) -> std::io::Result<()> {
    if let Ok(prev) = std::fs::read(path) {
        let mut bak = path.as_os_str().to_os_string();
        bak.push(".bak");
        let _ = atomic_write_with_mode(std::path::Path::new(&bak), &prev, mode.clone(), private);
    }
    atomic_write_with_mode(path, bytes, mode, private)
}

/// Like `atomic_write`, optionally preserving an explicit `mode` (when `None`, uses `0o600` if `private`).
pub fn atomic_write_with_mode(
    path: &std::path::Path,
    bytes: &[u8],
    mode: Option<std::fs::Permissions>,
    private: bool,
) -> std::io::Result<()> {
    use std::io::Write;
    let dir = path.parent().ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "no parent folder"))?;
    std::fs::create_dir_all(dir)?;
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(".oven-{}-{seq}-{}.tmp", std::process::id(), random_hex(4)));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        if let Some(m) = &mode {
            opts.mode(m.mode() & 0o777);
        } else if private {
            opts.mode(0o600);
        }
    }
    let res = (|| -> std::io::Result<()> {
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        if let Some(m) = &mode {
            std::fs::set_permissions(&tmp, m.clone())?;
        } else if private {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        }
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// Create a private (`0o700`) directory, setting permissions at creation time on Unix.
pub fn create_private_dir(dir: &std::path::Path) -> std::io::Result<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Run `f` holding pi's own lock on `real` (proper-lockfile: a `<file>.lock` folder; stale after 60 s so a slow
/// `pi auth` refresh never has its lock stolen mid-flight). Blocking: call from `spawn_blocking` inside async code.
pub fn with_lockfile<T, E>(
    real: &std::path::Path,
    label: &str,
    map_lock: impl Fn(String) -> E,
    f: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    struct Guard(PathBuf);
    impl Drop for Guard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }
    if let Some(parent) = real.parent() {
        std::fs::create_dir_all(parent).map_err(|e| map_lock(e.to_string()))?;
    }
    let mut lock_os = real.as_os_str().to_os_string();
    lock_os.push(".lock");
    let lock = PathBuf::from(lock_os);
    let mut guard = None;
    for _ in 0..80 {
        match std::fs::create_dir(&lock) {
            Ok(()) => {
                guard = Some(Guard(lock));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let stale = lock.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d.as_secs() > 60);
                if stale && std::fs::remove_dir(&lock).is_ok() {
                    continue;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) => return Err(map_lock(e.to_string())),
        }
    }
    let Some(_guard) = guard else {
        return Err(map_lock(format!("{label} is locked by pi; try again")));
    };
    f()
}

/// `bytes` random bytes from the OS as lowercase hex.
pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut buf))
            .expect("read /dev/urandom");
    }
    #[cfg(not(unix))]
    {
        use sha2::{Digest, Sha256};
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let mut out = 0;
        while out < buf.len() {
            let mut h = Sha256::new();
            h.update(std::process::id().to_le_bytes());
            h.update(COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed).to_le_bytes());
            h.update(crate::util::now_ms().to_le_bytes());
            let d = h.finalize();
            let take = (buf.len() - out).min(d.len());
            buf[out..out + take].copy_from_slice(&d[..take]);
            out += take;
        }
    }
    buf.iter().map(|b| format!("{b:02x}")).collect()
}
