//! 本機已安裝的遊戲：steamapps\libraryfolders.vdf 列出的各收藏庫資料夾中，
//! appmanifest_*.acf 的 StateFlags 含「已完整安裝」（4）的 app。全程唯讀。

use std::collections::{HashMap, HashSet};
use std::fs::DirEntry;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use keyvalues_parser::{Obj, Value};

use super::paths::read_text_with_retry;
use super::{ParseProblem, SteamError};

/// 各收藏庫的 appmanifest 與修改時間；有增減或修改就會不同。
pub type ManifestStamp = Vec<(PathBuf, Option<SystemTime>)>;

const LIBRARY_FILE: &str = "libraryfolders.vdf";
/// StateFlags 的「已完整安裝」位元。
const FULLY_INSTALLED: u32 = 4;

/// 忽略大小寫取得字串欄位。
fn field<'a>(obj: &'a Obj<'a>, name: &str) -> Option<&'a str> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, vs)| vs.iter().find_map(Value::get_str))
}

/// 解析 libraryfolders.vdf，回傳各收藏庫資料夾。
/// 此函式不知道路徑，錯誤只帶檔名，由 library_folders 補上完整路徑。
pub fn parse_library_folders(text: &str) -> Result<Vec<PathBuf>, SteamError> {
    let fail = |problem| SteamError::Parse(PathBuf::from(LIBRARY_FILE), problem);
    let vdf = keyvalues_parser::parse(text).map_err(|e| fail(ParseProblem::Text(e.to_string())))?;
    if !vdf.key.eq_ignore_ascii_case("libraryfolders") {
        return Err(fail(ParseProblem::WrongRoot("libraryfolders")));
    }
    let root = vdf
        .value
        .get_obj()
        .ok_or_else(|| fail(ParseProblem::NotABlock))?;
    let mut out: Vec<PathBuf> = Vec::new();
    for (key, values) in root.iter() {
        if key.parse::<u32>().is_err() {
            continue;
        }
        for v in values {
            let path = match v {
                // 舊格式："1" "D:\\Games"
                Value::Str(s) => Some(s.as_ref()),
                Value::Obj(o) => field(o, "path"),
            };
            if let Some(p) = path.filter(|p| !p.is_empty()) {
                let p = PathBuf::from(p);
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
    }
    Ok(out)
}

/// 解析一個 appmanifest_*.acf；已完整安裝時回傳 appid，否則（或看不懂）為 None。
pub fn parse_app_manifest(text: &str) -> Option<u32> {
    let vdf = keyvalues_parser::parse(text).ok()?;
    if !vdf.key.eq_ignore_ascii_case("AppState") {
        return None;
    }
    let obj = vdf.value.get_obj()?;
    let appid = field(obj, "appid")?.trim().parse::<u32>().ok()?;
    let flags = field(obj, "StateFlags")?.trim().parse::<u32>().ok()?;
    (flags & FULLY_INSTALLED != 0).then_some(appid)
}

/// libraryfolders.vdf 的路徑。
pub fn library_folders_path(root: &Path) -> PathBuf {
    root.join("steamapps").join(LIBRARY_FILE)
}

/// 比對用的路徑寫法：Windows 路徑不分大小寫，斜線統一為反斜線，去掉結尾的分隔符。
fn folder_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Steam 根目錄不在 libraryfolders.vdf 的清單中時補上。
/// 登錄檔的 SteamPath（如 c:/program files (x86)/steam）與清單的寫法常不同，
/// 用 folder_key 比對，避免同一個資料夾被掃描兩次。
fn add_root_folder(folders: &mut Vec<PathBuf>, root: &Path) {
    let key = folder_key(root);
    if !folders.iter().any(|f| folder_key(f) == key) {
        folders.push(root.to_path_buf());
    }
}

/// 讀取 libraryfolders.vdf 列出的所有收藏庫資料夾（含 Steam 根目錄）。
pub fn library_folders(root: &Path) -> Result<Vec<PathBuf>, SteamError> {
    let path = library_folders_path(root);
    let text = read_text_with_retry(&path)?;
    let mut folders = parse_library_folders(&text).map_err(|e| match e {
        SteamError::Parse(_, msg) => SteamError::Parse(path.clone(), msg),
        other => other,
    })?;
    add_root_folder(&mut folders, root);
    Ok(folders)
}

/// 各收藏庫的 appmanifest_*.acf；收藏庫資料夾不存在（例如外接硬碟沒接）時略過。
fn manifests(folders: &[PathBuf]) -> impl Iterator<Item = DirEntry> {
    folders
        .iter()
        .filter_map(|f| std::fs::read_dir(f.join("steamapps")).ok())
        .flat_map(|entries| entries.flatten())
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("appmanifest_") && name.ends_with(".acf")
        })
}

/// 各收藏庫 appmanifest 目前的狀態（只讀中繼資料）。
pub fn manifest_stamp(folders: &[PathBuf]) -> ManifestStamp {
    manifests(folders)
        .map(|entry| {
            let modified = entry.metadata().and_then(|m| m.modified()).ok();
            (entry.path(), modified)
        })
        .collect()
}

/// 一次掃描各收藏庫的結果。
#[derive(Default)]
pub struct InstalledScan {
    /// 已完整安裝的 appmanifest 與它的 appid。
    installed: HashMap<PathBuf, u32>,
    /// 存在卻讀不到的 appmanifest，例如被 Steam 鎖住（下載中）。
    unreadable: Vec<PathBuf>,
}

impl InstalledScan {
    /// 讀各收藏庫的 appmanifest。看不懂的、讀目錄後才被刪掉的（解除安裝中）當成沒安裝；
    /// 讀不到的沿用 last 的結果，不讓已安裝的遊戲因為檔案被鎖住而消失。
    pub fn read(folders: &[PathBuf], last: &Self) -> Self {
        let mut scan = Self::default();
        for path in manifests(folders).map(|entry| entry.path()) {
            let appid = match read_text_with_retry(&path) {
                Ok(text) => parse_app_manifest(&text),
                Err(SteamError::Io(_, e)) if e.kind() == ErrorKind::NotFound => None,
                Err(_) => {
                    scan.unreadable.push(path.clone());
                    last.installed.get(&path).copied()
                }
            };
            if let Some(appid) = appid {
                scan.installed.insert(path, appid);
            }
        }
        scan
    }

    pub fn appids(&self) -> HashSet<u32> {
        self.installed.values().copied().collect()
    }

    /// 上次讀不到的 appmanifest 現在有沒有讀得到的；放開鎖不會改修改時間，只能試讀。
    /// 每次監看都會呼叫，所以不重試。
    pub fn any_readable_again(&self) -> bool {
        self.unreadable.iter().any(|p| std::fs::read(p).is_ok())
    }

    /// 不再試讀目前讀不到的 appmanifest。
    pub fn forget_unreadable(&mut self) {
        self.unreadable.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIBRARY: &str = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Steam"
		"label"		""
		"apps"
		{
			"10"		"100"
		}
	}
	"1"
	{
		"path"		"D:\\Games\\SteamLibrary"
	}
}
"#;

    fn load_installed(root: &Path) -> Result<HashSet<u32>, SteamError> {
        library_folders(root)
            .map(|folders| InstalledScan::read(&folders, &InstalledScan::default()).appids())
    }

    fn manifest(appid: &str, flags: &str) -> String {
        format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\"name\"\t\t\"Sample\"\n}}\n"
        )
    }

    #[test]
    fn library_folders_lists_paths() {
        let folders = parse_library_folders(LIBRARY).unwrap();
        assert_eq!(
            folders,
            [
                PathBuf::from("C:\\Steam"),
                PathBuf::from("D:\\Games\\SteamLibrary")
            ]
        );
        assert!(matches!(
            parse_library_folders("\"other\" {}"),
            Err(SteamError::Parse(..))
        ));
        assert!(parse_library_folders("{{{").is_err());
    }

    /// 舊格式的值直接是路徑，旁邊還有不是收藏庫的字串鍵。
    #[test]
    fn old_library_format_lists_only_numbered_paths() {
        let text = r#""LibraryFolders"
{
	"TimeNextStatsReport"		"1700000000"
	"ContentStatsID"		"-123456"
	"1"		"D:\\Games"
	"2"		"E:\\SteamLibrary"
}"#;
        assert_eq!(
            parse_library_folders(text).unwrap(),
            [
                PathBuf::from("D:\\Games"),
                PathBuf::from("E:\\SteamLibrary")
            ]
        );
    }

    #[test]
    fn manifest_installed_only_when_fully_installed() {
        assert_eq!(parse_app_manifest(&manifest("10", "4")), Some(10));
        // 4 加上「需要更新」（2）仍算已安裝。
        assert_eq!(parse_app_manifest(&manifest("11", "6")), Some(11));
        assert_eq!(parse_app_manifest(&manifest("12", "1026")), None);
        assert_eq!(parse_app_manifest(&manifest("x", "4")), None);
        assert_eq!(parse_app_manifest("garbage {"), None);
    }

    /// 測試用暫存資料夾；離開作用域（含 panic）時清除。
    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(tag: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("scs-installed-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn write(&self, rel: &str, text: &str) {
            let p = self.0.join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, text).unwrap();
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn load_installed_reads_all_library_folders() {
        let root = TempRoot::new("ok");
        let second = root.0.join("lib2");
        let lib = format!(
            "\"libraryfolders\"\n{{\n\"0\" {{ \"path\" \"{}\" }}\n\"1\" {{ \"path\" \"{}\" }}\n\"2\" {{ \"path\" \"{}\" }}\n}}\n",
            root.0.display().to_string().replace('\\', "\\\\"),
            second.display().to_string().replace('\\', "\\\\"),
            root.0
                .join("missing")
                .display()
                .to_string()
                .replace('\\', "\\\\"),
        );
        root.write("steamapps/libraryfolders.vdf", &lib);
        root.write("steamapps/appmanifest_10.acf", &manifest("10", "4"));
        root.write("steamapps/appmanifest_11.acf", &manifest("11", "1026"));
        root.write("steamapps/other.txt", "x");
        root.write("lib2/steamapps/appmanifest_20.acf", &manifest("20", "6"));
        root.write("lib2/steamapps/appmanifest_21.acf", "broken {");
        let installed = load_installed(&root.0).unwrap();
        assert_eq!(installed, HashSet::from([10, 20]));
    }

    #[test]
    fn one_unreadable_manifest_keeps_the_rest() {
        let root = TempRoot::new("unreadable");
        // 以資料夾冒充 manifest：讀取一定失敗，且不是 NotFound。
        std::fs::create_dir_all(root.0.join("steamapps/appmanifest_5.acf")).unwrap();
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        root.write("steamapps/appmanifest_10.acf", &manifest("10", "4"));
        let installed = load_installed(&root.0).unwrap();
        assert_eq!(installed, HashSet::from([10]));
    }

    #[test]
    fn root_in_other_case_and_slashes_is_scanned_once() {
        // 登錄檔的 SteamPath 與 libraryfolders.vdf 對同一個資料夾的寫法不同。
        let mut folders = parse_library_folders(
            r#""libraryfolders" { "0" { "path" "C:\\Program Files (x86)\\Steam" } }"#,
        )
        .unwrap();
        add_root_folder(&mut folders, Path::new("c:/program files (x86)/steam"));
        assert_eq!(folders, [PathBuf::from("C:\\Program Files (x86)\\Steam")]);
        // 結尾多一個斜線也算同一個。
        add_root_folder(&mut folders, Path::new("c:/program files (x86)/steam/"));
        assert_eq!(folders.len(), 1);
        // 不同資料夾仍會補上。
        add_root_folder(&mut folders, Path::new("D:/Steam"));
        assert_eq!(folders.len(), 2);
    }

    #[test]
    fn missing_library_file_is_io_error() {
        let root = TempRoot::new("missing");
        assert!(matches!(load_installed(&root.0), Err(SteamError::Io(..))));
    }
}
