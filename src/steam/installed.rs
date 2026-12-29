//! Locally installed games: in each library folder listed in steamapps\libraryfolders.vdf,
//! the apps whose appmanifest_*.acf StateFlags include "fully installed" (4). Read-only throughout.

use std::collections::{HashMap, HashSet};
use std::fs::DirEntry;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use keyvalues_parser::{Obj, Value};

use super::paths::{parse_key_values, read_text_with_retry};
use super::{ParseProblem, SteamError};

/// The appmanifests of each library and their modification times; differs when any is added, removed or changed.
pub type ManifestStamp = Vec<(PathBuf, Option<SystemTime>)>;

const LIBRARY_FILE: &str = "libraryfolders.vdf";
/// The "fully installed" bit of StateFlags.
const FULLY_INSTALLED: u32 = 4;

/// Gets a string field, ignoring case.
fn field<'a>(obj: &'a Obj<'a>, name: &str) -> Option<&'a str> {
    obj.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .and_then(|(_, vs)| vs.iter().find_map(Value::get_str))
}

/// Parses libraryfolders.vdf and returns the library folders.
/// This function does not know the path: errors carry only the file name, and library_folders adds the full path.
pub fn parse_library_folders(text: &str) -> Result<Vec<PathBuf>, SteamError> {
    let fail = |problem| SteamError::Parse(PathBuf::from(LIBRARY_FILE), problem);
    let vdf = parse_key_values(text).map_err(fail)?;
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
                // Old format: "1" "D:\\Games"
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

/// Parses one appmanifest_*.acf; returns the appid when fully installed, otherwise (or when not understood) None.
pub fn parse_app_manifest(text: &str) -> Option<u32> {
    let vdf = parse_key_values(text).ok()?;
    if !vdf.key.eq_ignore_ascii_case("AppState") {
        return None;
    }
    let obj = vdf.value.get_obj()?;
    let appid = field(obj, "appid")?.trim().parse::<u32>().ok()?;
    let flags = field(obj, "StateFlags")?.trim().parse::<u32>().ok()?;
    (flags & FULLY_INSTALLED != 0).then_some(appid)
}

/// The installdir of an appmanifest_*.acf: the game's folder under steamapps\common. None when it
/// is missing, or is anything other than one plain folder name (such as `..` or a path), so the
/// folder can never be outside steamapps\common. A name that ends in a dot or a space is refused
/// too: Windows drops those, so `...` would be steamapps\common itself. The rules are those of
/// Windows on every system.
pub fn parse_install_dir(text: &str) -> Option<String> {
    let vdf = parse_key_values(text).ok()?;
    if !vdf.key.eq_ignore_ascii_case("AppState") {
        return None;
    }
    let dir = field(vdf.value.get_obj()?, "installdir")?;
    // A slash at the end is not seen in the components below, and a backslash only on Windows.
    if dir.contains(['/', '\\']) || dir.ends_with(['.', ' ']) {
        return None;
    }
    let mut parts = Path::new(dir).components();
    match (parts.next(), parts.next()) {
        (Some(Component::Normal(_)), None) => Some(dir.to_string()),
        _ => None,
    }
}

/// The install folder of a game: steamapps\common\<installdir> in the first library whose
/// appmanifest names it and where that folder exists. Only reads; a folder that does not exist
/// is never created, and gives None. An appmanifest that is there but cannot be read is an error,
/// unless another library has the game.
pub fn install_folder(folders: &[PathBuf], appid: u32) -> Result<Option<PathBuf>, SteamError> {
    let mut unread = None;
    for library in folders {
        let apps = library.join("steamapps");
        let manifest = apps.join(format!("appmanifest_{appid}.acf"));
        let dir = match read_text_with_retry(&manifest) {
            Ok(text) => {
                parse_install_dir(&text).ok_or(SteamError::Parse(manifest, ParseProblem::Damaged))
            }
            Err(SteamError::Io(_, e)) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => Err(e),
        };
        match dir.map(|dir| apps.join("common").join(dir)) {
            Ok(path) if path.is_dir() => return Ok(Some(path)),
            Ok(_) => {}
            Err(e) => unread = unread.or(Some(e)),
        }
    }
    unread.map_or(Ok(None), Err)
}

/// The DLC whose files an appmanifest_*.acf lists as installed (InstalledDepots, dlcappid); none
/// when the game is not fully installed. DLC without files of their own are not there.
fn parse_installed_dlc(text: &str) -> Vec<u32> {
    if parse_app_manifest(text).is_none() {
        return Vec::new();
    }
    let Ok(vdf) = parse_key_values(text) else {
        return Vec::new();
    };
    let depots = (vdf.value.get_obj().into_iter())
        .flat_map(|app| app.iter())
        .filter(|(key, _)| key.eq_ignore_ascii_case("InstalledDepots"))
        .flat_map(|(_, values)| values.iter().filter_map(Value::get_obj));
    depots
        .flat_map(|depots| depots.iter())
        .flat_map(|(_, values)| values.iter().filter_map(Value::get_obj))
        .filter_map(|depot| field(depot, "dlcappid")?.trim().parse().ok())
        .collect()
}

/// The DLC of a game that are installed on this computer, from its appmanifest. Only reads; what
/// cannot be read counts as not known to be installed.
pub fn installed_dlc(root: &Path, appid: u32) -> HashSet<u32> {
    let folders = library_folders(root).unwrap_or_default();
    let manifest = |library: PathBuf| {
        let file = library.join("steamapps");
        read_text_with_retry(&file.join(format!("appmanifest_{appid}.acf"))).ok()
    };
    (folders.into_iter().filter_map(manifest))
        .flat_map(|text| parse_installed_dlc(&text))
        .collect()
}

/// Path of libraryfolders.vdf.
pub fn library_folders_path(root: &Path) -> PathBuf {
    root.join("steamapps").join(LIBRARY_FILE)
}

/// Path form used for comparing: Windows paths ignore case, slashes become backslashes, a trailing separator is dropped.
fn folder_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Adds the Steam root folder when it is not in the libraryfolders.vdf list.
/// The registry's SteamPath (such as c:/program files (x86)/steam) is often written differently from the list,
/// so folder_key compares them, and the same folder is not scanned twice.
fn add_root_folder(folders: &mut Vec<PathBuf>, root: &Path) {
    let key = folder_key(root);
    if !folders.iter().any(|f| folder_key(f) == key) {
        folders.push(root.to_path_buf());
    }
}

/// Reads every library folder listed in libraryfolders.vdf (the Steam root folder included).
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

/// The appmanifest_*.acf files of each library; a library folder that does not exist (such as an unplugged external drive) is skipped.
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

/// Current state of each library's appmanifests (metadata only).
pub fn manifest_stamp(folders: &[PathBuf]) -> ManifestStamp {
    manifests(folders)
        .map(|entry| {
            let modified = entry.metadata().and_then(|m| m.modified()).ok();
            (entry.path(), modified)
        })
        .collect()
}

/// Result of one scan of the libraries.
#[derive(Default)]
pub struct InstalledScan {
    /// Fully installed appmanifests and their appids.
    installed: HashMap<PathBuf, u32>,
    /// Appmanifests that exist but cannot be read, such as ones Steam has locked (while downloading).
    unreadable: Vec<PathBuf>,
}

impl InstalledScan {
    /// Reads each library's appmanifests. One not understood, or deleted after the folder was read (being uninstalled), counts as not installed;
    /// one that cannot be read keeps the result from last, so an installed game does not vanish because its file is locked.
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

    /// The games whose appmanifest could not be read.
    pub fn unreadable_appids(&self) -> Vec<u32> {
        let appid = |path: &PathBuf| {
            let name = path.file_stem()?.to_str()?;
            name.strip_prefix("appmanifest_")?.parse().ok()
        };
        self.unreadable.iter().filter_map(appid).collect()
    }

    /// Whether any appmanifest that could not be read last time can be read now; releasing a lock does not change the modification time, so only a read attempt tells.
    /// Called on every watch, so it does not retry.
    pub fn any_readable_again(&self) -> bool {
        self.unreadable.iter().any(|p| std::fs::read(p).is_ok())
    }

    /// Stops trying to read the appmanifests that cannot be read now.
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

    /// In the old format the value is the path itself, next to string keys that are not libraries.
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
        // 4 plus "update required" (2) still counts as installed.
        assert_eq!(parse_app_manifest(&manifest("11", "6")), Some(11));
        assert_eq!(parse_app_manifest(&manifest("12", "1026")), None);
        assert_eq!(parse_app_manifest(&manifest("x", "4")), None);
        assert_eq!(parse_app_manifest("garbage {"), None);
    }

    const WITH_DLC: &str = r#"
"AppState"
{
	"appid"		"10"
	"StateFlags"		"4"
	"InstalledDepots"
	{
		"11"
		{
			"manifest"		"1"
			"size"		"5"
		}
		"21"
		{
			"manifest"		"2"
			"dlcappid"		"20"
		}
		"22"
		{
			"dlcappid"		"20"
		}
		"31"
		{
			"DlcAppId"		"30"
		}
		"41"
		{
			"dlcappid"		"x"
		}
	}
	"SharedDepots"
	{
		"51"
		{
			"dlcappid"		"50"
		}
	}
}
"#;

    #[test]
    fn installed_dlc_come_from_the_depots_of_an_installed_game() {
        assert_eq!(parse_installed_dlc(WITH_DLC), [20, 20, 30]);
        let half = WITH_DLC.replace(r#""StateFlags"		"4""#, r#""StateFlags"		"1026""#);
        assert_ne!(half, WITH_DLC);
        assert_eq!(
            parse_installed_dlc(&half),
            [0_u32; 0],
            "not fully installed"
        );
        assert_eq!(parse_installed_dlc(&manifest("10", "4")), [0_u32; 0]);
        assert_eq!(parse_installed_dlc("garbage {"), [0_u32; 0]);
    }

    #[test]
    fn installed_dlc_are_read_from_every_library() {
        let root = TempRoot::new("dlc");
        assert!(installed_dlc(&root.0, 10).is_empty(), "no library file");
        let second = root.0.join("lib2");
        let second = second.display().to_string().replace('\\', "\\\\");
        root.write(
            "steamapps/libraryfolders.vdf",
            &format!("\"libraryfolders\"\n{{\n\"1\" {{ \"path\" \"{second}\" }}\n}}\n"),
        );
        root.write("lib2/steamapps/appmanifest_10.acf", WITH_DLC);
        assert_eq!(installed_dlc(&root.0, 10), [20, 30].into());
        assert!(installed_dlc(&root.0, 11).is_empty());
    }

    /// Temporary folder for tests; removed when it leaves scope (panics included).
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
        // A folder posing as a manifest: reading it always fails, and not with NotFound.
        std::fs::create_dir_all(root.0.join("steamapps/appmanifest_5.acf")).unwrap();
        root.write("steamapps/libraryfolders.vdf", "\"libraryfolders\" { }");
        root.write("steamapps/appmanifest_10.acf", &manifest("10", "4"));
        let installed = load_installed(&root.0).unwrap();
        assert_eq!(installed, HashSet::from([10]));
    }

    #[test]
    fn root_in_other_case_and_slashes_is_scanned_once() {
        // The registry's SteamPath and libraryfolders.vdf write the same folder differently.
        let mut folders = parse_library_folders(
            r#""libraryfolders" { "0" { "path" "C:\\Program Files (x86)\\Steam" } }"#,
        )
        .unwrap();
        add_root_folder(&mut folders, Path::new("c:/program files (x86)/steam"));
        assert_eq!(folders, [PathBuf::from("C:\\Program Files (x86)\\Steam")]);
        // One more trailing slash is still the same folder.
        add_root_folder(&mut folders, Path::new("c:/program files (x86)/steam/"));
        assert_eq!(folders.len(), 1);
        // A different folder is still added.
        add_root_folder(&mut folders, Path::new("D:/Steam"));
        assert_eq!(folders.len(), 2);
    }

    fn manifest_in(dir: &str) -> String {
        format!("\"AppState\"\n{{\n\t\"appid\"\t\t\"10\"\n\t\"installdir\"\t\t\"{dir}\"\n}}\n")
    }

    #[test]
    fn install_dir_is_one_plain_folder_name() {
        assert_eq!(
            parse_install_dir(&manifest_in("Sample Game")).as_deref(),
            Some("Sample Game")
        );
        assert_eq!(
            parse_install_dir(&manifest_in(" Leading.space")).as_deref(),
            Some(" Leading.space")
        );
        for bad in [
            "",
            "..",
            ".",
            "...",
            "....",
            "Game.",
            "Game ",
            " ",
            "Game. ",
            "a\\\\b",
            "a/b",
            "a/",
            "a\\\\",
            "C:\\\\Games",
            "\\\\x",
            "/x",
        ] {
            assert_eq!(parse_install_dir(&manifest_in(bad)), None, "{bad}");
        }
        // No installdir, another root key, or text that is not understood.
        assert_eq!(parse_install_dir(&manifest("10", "4")), None);
        assert_eq!(
            parse_install_dir("\"Other\" { \"installdir\" \"x\" }"),
            None
        );
        assert_eq!(parse_install_dir("garbage {"), None);
    }

    #[test]
    fn install_folder_is_found_in_the_library_that_has_it() {
        let root = TempRoot::new("folder");
        let first = root.0.join("one");
        let second = root.0.join("two");
        // The first library names a folder that is gone; the second has it.
        root.write("one/steamapps/appmanifest_10.acf", &manifest_in("Gone"));
        root.write("two/steamapps/appmanifest_10.acf", &manifest_in("Here"));
        std::fs::create_dir_all(second.join("steamapps/common/Here")).unwrap();
        let folders = [first.clone(), second.clone()];
        let find = |folders: &[PathBuf], appid| install_folder(folders, appid).unwrap();
        let here = second.join("steamapps").join("common").join("Here");
        assert_eq!(find(&folders, 10), Some(here.clone()));
        // A game without an appmanifest, or whose folder is missing everywhere, has none, and
        // nothing is created.
        assert_eq!(find(&folders, 11), None);
        assert_eq!(find(&folders[..1], 10), None);
        assert!(!first.join("steamapps/common").exists());
        // A file with the folder's name is not a folder.
        root.write("one/steamapps/common/Gone", "x");
        assert_eq!(find(&folders[..1], 10), None);
        // An appmanifest that is not understood does not hide the library that has the game.
        root.write("one/steamapps/appmanifest_10.acf", "garbage {");
        assert_eq!(find(&folders, 10), Some(here));
        let Err(SteamError::Parse(path, _)) = install_folder(&folders[..1], 10) else {
            panic!("expected a parse error");
        };
        assert_eq!(path, first.join("steamapps").join("appmanifest_10.acf"));
    }

    #[test]
    fn missing_library_file_is_io_error() {
        let root = TempRoot::new("missing");
        assert!(matches!(load_installed(&root.0), Err(SteamError::Io(..))));
    }
}
