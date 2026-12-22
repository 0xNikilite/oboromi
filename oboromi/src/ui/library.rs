use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use oboromi::cpu::nup::Package;
use qtbridge::QmlObject;
use serde_json::{Value, json};

use super::image_data_url;

#[derive(Clone, Debug)]
struct TitleEntry {
    name: String,
    format: String,
    path: String,
    version: String,
    publisher: String,
    program_id: String,
    cover: String,
    size_bytes: u64,
}

impl TitleEntry {
    fn demo() -> Self {
        Self {
            name: "oboromi demo".to_string(),
            format: "NRO".to_string(),
            path: String::new(),
            version: String::new(),
            publisher: String::new(),
            program_id: String::new(),
            cover: String::new(),
            size_bytes: 0,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "format": self.format,
            "path": self.path,
            "version": self.version,
            "publisher": self.publisher,
            "programId": self.program_id,
            "cover": self.cover,
            "sizeText": format_size(self.size_bytes),
        })
    }
}

fn format_size(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if bytes == 0 {
        String::new()
    } else if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn c_str_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn read_nacp_metadata(title: &mut TitleEntry, nacp: &[u8]) {
    if nacp.len() < 0x3070 {
        return;
    }
    for i in 0..16 {
        let base = i * 0x300;
        let name = c_str_field(&nacp[base..base + 0x200]);
        if !name.is_empty() {
            title.name = name;
            title.publisher = c_str_field(&nacp[base + 0x200..base + 0x300]);
            break;
        }
    }
    title.version = c_str_field(&nacp[0x3060..0x3070]);
}

fn read_at(file: &mut File, file_size: u64, offset: u64, len: u64) -> Option<Vec<u8>> {
    if len == 0 || len > 1024 * 1024 || offset > file_size || len > file_size - offset {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0_u8; len as usize];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn parse_title(path: &Path) -> Option<TitleEntry> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    let abs_path = fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .into_owned();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();

    let mut title = TitleEntry {
        name: stem,
        format: String::new(),
        path: abs_path,
        version: String::new(),
        publisher: String::new(),
        program_id: String::new(),
        cover: String::new(),
        size_bytes: meta.len(),
    };

    if ext == "nup" {
        let file = File::open(path).ok()?;
        let pkg = Package::open(file).ok()?;
        title.format = "NUP".to_string();
        if pkg.id != 0 {
            title.program_id = format!("{:016x}", pkg.id);
        }
        for (&tag, data) in &pkg.metadata {
            match tag {
                0 => title.program_id = String::from_utf8_lossy(data).into_owned(),
                2 => read_nacp_metadata(&mut title, data),
                3 => title.cover = image_data_url(data),
                4 => title.version = c_str_field(data),
                5 => {
                    let s = c_str_field(data);
                    if !s.is_empty() {
                        title.name = s;
                    }
                }
                6 => title.publisher = c_str_field(data),
                _ => {}
            }
        }
        return Some(title);
    }

    if ext != "nro" {
        return None;
    }

    let mut file = File::open(path).ok()?;
    let mut header = [0_u8; 0x80];
    file.read_exact(&mut header).ok()?;
    if &header[16..20] != b"NRO0" {
        return None;
    }
    let nro_size = u64::from(u32::from_le_bytes(header[0x18..0x1c].try_into().ok()?));
    if nro_size < 0x80 || nro_size > meta.len() {
        return None;
    }
    title.format = "NRO".to_string();

    if let Some(aset) = read_at(&mut file, meta.len(), nro_size, 0x38)
        && aset.starts_with(b"ASET")
    {
        let read_section = |file: &mut File, pos: usize| -> Option<Vec<u8>> {
            let off = u64::from_le_bytes(aset[pos..pos + 8].try_into().ok()?);
            let len = u64::from_le_bytes(aset[pos + 8..pos + 16].try_into().ok()?);
            read_at(file, meta.len(), nro_size.checked_add(off)?, len)
        };
        if let Some(icon) = read_section(&mut file, 8) {
            title.cover = image_data_url(&icon);
        }
        if let Some(nacp) = read_section(&mut file, 24) {
            read_nacp_metadata(&mut title, &nacp);
        }
    }

    Some(title)
}

fn scan_dir(dir: &Path, recursive: bool, out: &mut Vec<TitleEntry>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if recursive {
                scan_dir(&path, true, out);
            }
        } else if ft.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && (ext.eq_ignore_ascii_case("nro") || ext.eq_ignore_ascii_case("nup"))
            && let Some(title) = parse_title(&path)
        {
            out.push(title);
        }
    }
}

fn settings_path() -> Option<PathBuf> {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg).join("oboromi").join("settings.json"));
    }
    std::env::var("HOME")
        .ok()
        .map(|h| PathBuf::from(h).join(".config").join("oboromi").join("settings.json"))
}

fn load_settings() -> (String, bool, i32) {
    let Some(path) = settings_path() else {
        return (String::new(), true, 60);
    };
    let Ok(text) = fs::read_to_string(path) else {
        return (String::new(), true, 60);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return (String::new(), true, 60);
    };
    let folder = val
        .get("folder")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let recursive = val.get("recursive").and_then(Value::as_bool).unwrap_or(true);
    let timeout = val
        .get("timeout")
        .and_then(Value::as_i64)
        .unwrap_or(60)
        .clamp(1, 3600) as i32;
    (folder, recursive, timeout)
}

fn save_settings(folder: &str, recursive: bool, timeout: i32) {
    let Some(path) = settings_path() else {
        return;
    };
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let body = json!({
        "folder": folder,
        "recursive": recursive,
        "timeout": timeout,
    });
    let _ = fs::write(path, serde_json::to_string_pretty(&body).unwrap_or_default());
}

fn strip_file_url(url_or_path: &str) -> String {
    if let Some(rest) = url_or_path.strip_prefix("file://") {
        // Basic percent-decoding for spaces etc.
        let bytes = rest.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%' && i + 2 < bytes.len() {
                if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
                    && let Ok(val) = u8::from_str_radix(hex, 16)
                {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    } else {
        url_or_path.to_string()
    }
}

pub struct LibraryBackend {
    all_titles: Vec<TitleEntry>,
    titles: Vec<Value>,
    folder: String,
    recursive: bool,
    timeout: i32,
    search: String,
    status: String,
    scanning: bool,
    error_message: String,
}

impl Default for LibraryBackend {
    fn default() -> Self {
        let (folder, recursive, timeout) = load_settings();
        let status = if folder.is_empty() {
            "game rendering is in development.".to_string()
        } else {
            String::new()
        };
        Self {
            all_titles: Vec::new(),
            titles: Vec::new(),
            folder,
            recursive,
            timeout,
            search: String::new(),
            status,
            scanning: false,
            error_message: String::new(),
        }
    }
}

#[qtbridge::qobject(Singleton)]
impl LibraryBackend {
    qproperty!("titles", Member = titles, Notify = titles_changed);
    qproperty!("folder", Member = folder, Write = set_folder, Notify = folder_changed);
    qproperty!("recursive", Member = recursive, Write = set_recursive, Notify = recursive_changed);
    qproperty!("timeout", Member = timeout, Write = set_timeout, Notify = timeout_changed);
    qproperty!("search", Member = search, Write = set_search, Notify = search_changed);
    qproperty!("status", Member = status, Notify = status_changed);
    qproperty!("scanning", Member = scanning, Notify = scanning_changed);
    qproperty!("errorMessage", Member = error_message, Notify = error_message_changed);

    #[qsignal(qml_name = "titlesChanged")]
    fn titles_changed(&mut self);

    #[qsignal(qml_name = "folderChanged")]
    fn folder_changed(&mut self);

    #[qsignal(qml_name = "recursiveChanged")]
    fn recursive_changed(&mut self);

    #[qsignal(qml_name = "timeoutChanged")]
    fn timeout_changed(&mut self);

    #[qsignal(qml_name = "searchChanged")]
    fn search_changed(&mut self);

    #[qsignal(qml_name = "statusChanged")]
    fn status_changed(&mut self);

    #[qsignal(qml_name = "scanningChanged")]
    fn scanning_changed(&mut self);

    #[qsignal(qml_name = "errorMessageChanged")]
    fn error_message_changed(&mut self);

    #[qsignal(qml_name = "launchRequested")]
    fn launch_requested(&mut self, title: Value);

    fn set_folder(&mut self, raw: String) {
        let path = strip_file_url(&raw);
        if self.folder == path {
            return;
        }
        self.folder = path;
        save_settings(&self.folder, self.recursive, self.timeout);
        self.folder_changed();
        self.search.clear();
        self.search_changed();
        self.scan();
    }

    fn set_recursive(&mut self, on: bool) {
        if self.recursive == on {
            return;
        }
        self.recursive = on;
        save_settings(&self.folder, self.recursive, self.timeout);
        self.recursive_changed();
        self.scan();
    }

    fn set_timeout(&mut self, seconds: i32) {
        let clamped = seconds.clamp(1, 3600);
        if self.timeout == clamped {
            return;
        }
        self.timeout = clamped;
        save_settings(&self.folder, self.recursive, self.timeout);
        self.timeout_changed();
    }

    fn set_search(&mut self, query: String) {
        if self.search == query {
            return;
        }
        self.search = query;
        self.search_changed();
        self.rebuild_filtered();
    }

    #[qslot]
    fn scan(&mut self) {
        if self.folder.is_empty() {
            self.all_titles.clear();
            self.rebuild_filtered();
            return;
        }
        if self.scanning {
            return;
        }
        self.scanning = true;
        self.scanning_changed();
        self.status = "Scanning...".to_string();
        self.status_changed();

        let folder = PathBuf::from(&self.folder);
        let recursive = self.recursive;
        let handle = self.get_thread_handle();
        std::thread::spawn(move || {
            let mut found = Vec::new();
            if folder.is_dir() {
                scan_dir(&folder, recursive, &mut found);
                found.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            }
            handle.invoke_mut(move |lib| lib.finish_scan(found));
        });
    }

    #[qslot(qml_name = "openFile")]
    fn open_file(&mut self, raw_path: String) {
        let path_str = strip_file_url(&raw_path);
        if path_str.is_empty() {
            return;
        }
        match parse_title(Path::new(&path_str)) {
            Some(title) => {
                self.error_message.clear();
                self.error_message_changed();
                self.launch_requested(title.to_json());
            }
            None => {
                self.error_message = "Select a valid NUP v1 game or NRO file. Update-only packages need a base game.".to_string();
                self.error_message_changed();
            }
        }
    }

    #[qslot(qml_name = "launchDemo")]
    fn launch_demo(&mut self) {
        self.launch_requested(TitleEntry::demo().to_json());
    }

    #[qslot(qml_name = "clearError")]
    fn clear_error(&mut self) {
        self.error_message.clear();
        self.error_message_changed();
    }

    fn finish_scan(&mut self, found: Vec<TitleEntry>) {
        self.all_titles = found;
        self.scanning = false;
        self.scanning_changed();
        self.rebuild_filtered();
    }

    fn rebuild_filtered(&mut self) {
        let q = self.search.trim().to_lowercase();
        self.titles = self
            .all_titles
            .iter()
            .filter(|t| {
                q.is_empty()
                    || t.name.to_lowercase().contains(&q)
                    || t.format.to_lowercase().contains(&q)
                    || t.program_id.to_lowercase().contains(&q)
            })
            .map(TitleEntry::to_json)
            .collect();
        self.titles_changed();

        let count = self.titles.len();
        self.status = if self.folder.is_empty() {
            "game rendering is in development.".to_string()
        } else if !Path::new(&self.folder).is_dir() {
            "Folder unavailable. Reconnect the drive or choose a different folder.".to_string()
        } else if count == 0 && !q.is_empty() {
            "No matches. Try another title or format.".to_string()
        } else if count == 0 {
            "Choose a folder with NUP or NRO files.".to_string()
        } else {
            let noun = if count == 1 { "title" } else { "titles" };
            format!("{count} {noun}   /   Double-click to run")
        };
        self.status_changed();
    }
}
