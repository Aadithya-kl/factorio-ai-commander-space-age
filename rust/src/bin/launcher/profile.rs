use fai::core::{cli::detect_factorio_paths, utils::atomic_write_text, Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io,
    net::{Ipv4Addr, Ipv6Addr},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};

pub(super) const MOD_VERSION: &str = "0.2.7";
pub(super) const DEFAULT_GAME_PORT: u16 = 34197;
pub(super) const DEFAULT_RCON_PORT: u16 = 27015;

#[derive(Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    #[default]
    Local,
    Remote,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub mode: Mode,
    pub factorio: String,
    pub save: String,
    pub mod_list: String,
    pub space_age: bool,
    pub game_port: u16,
    pub local_rcon_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    pub remote_save: String,
    pub remember: bool,
    key: Option<Vec<u8>>,
    remote_password: Option<Vec<u8>>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mode: Mode::Local,
            factorio: String::new(),
            save: String::new(),
            mod_list: String::new(),
            space_age: false,
            game_port: DEFAULT_GAME_PORT,
            local_rcon_port: DEFAULT_RCON_PORT,
            remote_host: "127.0.0.1".into(),
            remote_port: DEFAULT_RCON_PORT,
            remote_save: "default".into(),
            remember: false,
            key: None,
            remote_password: None,
        }
    }
}

impl Preferences {
    pub fn load(home: &Path) -> Result<Self> {
        let path = home.join("launcher.json");
        let mut values: Self = match fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .map_err(|_| Error::Value(format!("無法讀取設定檔 {}", path.display())))?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error.into()),
        };
        if values.factorio.is_empty() {
            let detected = detect_factorio_paths(None, None);
            if let Some(root) = detected.factorio_dir {
                let executable = root.join(r"bin\x64\factorio.exe");
                if executable.is_file() {
                    values.factorio = executable.to_string_lossy().into_owned();
                    values.space_age = root.join("data").join("space-age").is_dir();
                }
            }
        }
        Ok(values)
    }

    pub fn credentials(&self) -> Result<(String, String)> {
        if !self.remember {
            return Ok((String::new(), String::new()));
        }
        let decode = |value: &Option<Vec<u8>>| -> Result<String> {
            let Some(bytes) = value else {
                return Ok(String::new());
            };
            String::from_utf8(protect(bytes, false)?)
                .map_err(|_| Error::Value("無法讀取此帳號保存的密鑰".into()))
        };
        Ok((decode(&self.key)?, decode(&self.remote_password)?))
    }

    pub fn save(&mut self, home: &Path, key: &str, password: Option<&str>) -> Result<()> {
        if self.remember {
            self.key = Some(protect(key.as_bytes(), true)?);
            if let Some(password) = password {
                self.remote_password = Some(protect(password.as_bytes(), true)?);
            }
        } else {
            self.key = None;
            self.remote_password = None;
        }
        atomic_write_text(
            &home.join("launcher.json"),
            &serde_json::to_string_pretty(self)?,
        )
    }
}

fn protect(bytes: &[u8], encrypt: bool) -> Result<Vec<u8>> {
    let size = u32::try_from(bytes.len()).map_err(|_| Error::Value("密鑰太長".into()))?;
    let input = CRYPT_INTEGER_BLOB {
        cbData: size,
        pbData: bytes.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    // The input slice remains valid for the call. DPAPI owns the output until LocalFree.
    let ok = unsafe {
        if encrypt {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        }
    };
    if ok == 0 || output.pbData.is_null() {
        let detail = io::Error::last_os_error();
        return Err(Error::Io(format!("Windows 無法存取此帳號的密鑰：{detail}")));
    }
    let bytes = unsafe {
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        result
    };
    Ok(bytes)
}

pub(super) fn app_home() -> Result<PathBuf> {
    let root = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| Error::Io("找不到 Windows 的 Local AppData".into()))?;
    Ok(root.join("FactorioAICommander"))
}

pub(super) fn bundled_mod() -> Result<PathBuf> {
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| Error::Io("找不到啟動器目錄".into()))?;
    directory
        .ancestors()
        .map(|path| path.join("mod").join("factorio_ai_bridge"))
        .find(|path| path.join("info.json").is_file())
        .ok_or_else(|| Error::Io("找不到附帶的 Mod，請先完整解壓縮 Windows ZIP".into()))
}

pub(super) fn session_dir(home: &Path, mode: Mode, parts: &[&str]) -> PathBuf {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    let key = format!("{:x}", hash.finalize());
    home.join(if mode == Mode::Local {
        "servers"
    } else {
        "connections"
    })
    .join(&key[..24])
}

pub(super) fn lock_session(directory: &Path) -> Result<File> {
    fs::create_dir_all(directory)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(directory.join("launcher.lock"))
        .map_err(|e| Error::Io(format!("無法開啟這個伺服器的資料設定檔：{e}")))
}

pub(super) fn password(value: &str, label: &str) -> Result<()> {
    if value.is_empty() || value.len() > 512 || value.chars().any(char::is_control) {
        return Err(Error::Value(format!("請填寫有效的 {label}")));
    }
    Ok(())
}

pub(super) fn remote_host(input: &str) -> Result<String> {
    let input = input.trim();
    let ip = input
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(input);
    if let Ok(addr) = ip.parse::<Ipv6Addr>() {
        return Ok(format!("[{addr}]"));
    }
    if let Ok(addr) = input.parse::<Ipv4Addr>() {
        return Ok(addr.to_string());
    }
    let domain = input.strip_suffix('.').unwrap_or(input);
    if domain.len() <= 253
        && domain.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return Ok(input.to_ascii_lowercase());
    }
    Err(Error::Value(
        "主機請填 IP 或主機名稱，RCON 埠請另外填寫".into(),
    ))
}

pub(super) fn port(input: &str, label: &str) -> Result<u16> {
    input
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|&value| value > 0)
        .ok_or_else(|| Error::Value(format!("{label} 請填 1 到 65535")))
}
