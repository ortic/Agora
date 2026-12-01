//! The file manager of a cloud environment: listing folders, downloading and uploading files,
//! new folders, moving and deleting, small text files viewed and changed.
//!
//! Everything goes through [`Vm::exec`]: short shell scripts run as the environment's user,
//! with the paths always given as arguments (`$1`, `$2`), never put into the script. Large
//! files travel in chunks (a reply of the runner carries at most 24 MiB), folders are
//! downloaded as a `.tar.gz` made in the VM's /tmp first.

use std::time::Duration;

use serde::Serialize;

use super::vm::Vm;

/// Bytes read from a file per call (well under the runner's 24 MiB limit for a reply).
pub const READ_CHUNK: u64 = 8 * 1024 * 1024;
/// Bytes of an upload written per call.
pub const WRITE_CHUNK: usize = 4 * 1024 * 1024;
/// The largest file that can be uploaded.
pub const MAX_UPLOAD: u64 = 4 * 1024 * 1024 * 1024;
/// The largest text file shown and changed in the page.
pub const MAX_TEXT: u64 = 1024 * 1024;
/// The most entries of a folder that are listed.
const MAX_ENTRIES: usize = 5000;

const SHORT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub name: String,
    /// `dir`, `file`, `link` or `other`
    pub kind: &'static str,
    /// a link that leads to a folder
    pub to_dir: bool,
    pub size: u64,
    /// seconds since 1970
    pub modified: i64,
    /// e.g. `755`
    pub mode: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    /// the folder, as the VM names it
    pub path: String,
    pub entries: Vec<Entry>,
    /// it has more entries than are listed
    pub truncated: bool,
}

/// Is `path` one the file manager takes: absolute, without NUL, not absurdly long?
pub fn check_path(path: &str) -> Result<(), String> {
    if !path.starts_with('/') {
        return Err("give an absolute path (starting with /)".into());
    }
    if path.contains('\0') || path.len() > 4096 {
        return Err("that isn't a path".into());
    }
    Ok(())
}

/// A name inside a folder: no slashes, not `.` or `..`.
pub fn check_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') || name.len() > 255 {
        return Err("give a name without slashes".into());
    }
    Ok(())
}

/// `dir` and `name` joined.
pub fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') { format!("{dir}{name}") } else { format!("{dir}/{name}") }
}

/// Runs a script; its output when it succeeded, otherwise what it said went wrong.
async fn run(vm: &Vm, script: &str, args: &[&str], stdin: Option<&[u8]>, timeout: Duration) -> Result<Vec<u8>, (i32, String)> {
    let r = vm.exec(script, args, stdin, None, timeout).await.map_err(|e| (-1, e))?;
    if r.code == 0 {
        return Ok(r.stdout);
    }
    // `sh: 1: cd: can't cd to x` → `can't cd to x`; `rm: cannot remove 'x': …` stays
    let msg = r.stderr.lines().map(|l| l.trim_start_matches("sh: 1: ").trim()).filter(|l| !l.is_empty()).last().unwrap_or("it failed").to_string();
    Err((r.code, msg))
}

fn plain((_, msg): (i32, String)) -> String {
    msg
}

/// The entries of a folder: folders first, then by name.
pub async fn list(vm: &Vm, path: &str) -> Result<Listing, String> {
    let out = run(
        vm,
        "cd -- \"$1\" 2>/dev/null || { echo \"no such folder, or it can't be opened\" >&2; exit 2; }
         pwd
         find . -mindepth 1 -maxdepth 1 -printf '%y\\t%Y\\t%s\\t%T@\\t%m\\t%P\\0' 2>/dev/null | head -z -n \"$2\"",
        &[path, &(MAX_ENTRIES + 1).to_string()],
        None,
        SHORT,
    )
    .await
    .map_err(plain)?;
    Ok(parse_listing(&out))
}

fn parse_listing(out: &[u8]) -> Listing {
    let text = String::from_utf8_lossy(out);
    let (path, rest) = text.split_once('\n').unwrap_or((&text, ""));
    let mut entries: Vec<Entry> = rest
        .split('\0')
        .filter(|r| !r.is_empty())
        .filter_map(|r| {
            let f: Vec<&str> = r.splitn(6, '\t').collect();
            let [kind, target, size, modified, mode, name] = f.as_slice() else { return None };
            Some(Entry {
                name: name.to_string(),
                kind: match *kind {
                    "d" => "dir",
                    "f" => "file",
                    "l" => "link",
                    _ => "other",
                },
                to_dir: *kind == "l" && *target == "d",
                size: size.parse().unwrap_or(0),
                modified: modified.split('.').next().and_then(|s| s.parse().ok()).unwrap_or(0),
                mode: mode.to_string(),
            })
        })
        .collect();
    let truncated = entries.len() > MAX_ENTRIES;
    entries.truncate(MAX_ENTRIES);
    let dirish = |e: &Entry| e.kind == "dir" || e.to_dir;
    entries.sort_by(|a, b| dirish(b).cmp(&dirish(a)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.name.cmp(&b.name)));
    Listing { path: path.trim().to_string(), entries, truncated }
}

/// What `path` is: a folder, or a file with its size (following links).
pub enum What {
    Dir,
    File(u64),
}

pub async fn what(vm: &Vm, path: &str) -> Result<What, String> {
    let out = run(
        vm,
        "if [ -d \"$1\" ]; then echo d; elif [ -f \"$1\" ]; then [ -r \"$1\" ] || { echo \"it can't be read\" >&2; exit 3; }; stat -L -c %s -- \"$1\";
         else echo 'no such file' >&2; exit 2; fi",
        &[path],
        None,
        SHORT,
    )
    .await
    .map_err(plain)?;
    let s = String::from_utf8_lossy(&out).trim().to_string();
    if s == "d" { Ok(What::Dir) } else { s.parse().map(What::File).map_err(|_| "it can't be read".to_string()) }
}

/// Bytes `offset..offset+len` of a file.
pub async fn read_chunk(vm: &Vm, path: &str, offset: u64, len: u64) -> Result<Vec<u8>, String> {
    run(
        vm,
        "dd if=\"$1\" iflag=skip_bytes,count_bytes skip=\"$2\" count=\"$3\" bs=1M status=none",
        &[path, &offset.to_string(), &len.to_string()],
        None,
        Duration::from_secs(120),
    )
    .await
    .map_err(plain)
}

/// Packs a folder into a `.tar.gz` in the VM's /tmp; answers its path and size. (Archives
/// left behind by downloads that broke off are removed after two hours.)
pub async fn pack(vm: &Vm, path: &str) -> Result<(String, u64), String> {
    let out = run(
        vm,
        "find /tmp -maxdepth 1 -name 'agora-download-*' -mmin +120 -delete 2>/dev/null
         t=$(mktemp /tmp/agora-download-XXXXXXXX) || exit 1
         tar -czf \"$t\" --ignore-failed-read -C \"$(dirname -- \"$1\")\" -- \"$(basename -- \"$1\")\" 2>/dev/null
         [ $? -le 1 ] || { rm -f \"$t\"; echo \"the folder can't be packed\" >&2; exit 1; }
         echo \"$t\"; stat -c %s -- \"$t\"",
        &[path],
        None,
        Duration::from_secs(1800),
    )
    .await
    .map_err(plain)?;
    let text = String::from_utf8_lossy(&out);
    let mut lines = text.lines();
    match (lines.next(), lines.next().and_then(|s| s.trim().parse().ok())) {
        (Some(t), Some(size)) => Ok((t.trim().to_string(), size)),
        _ => Err("the folder can't be packed".into()),
    }
}

/// Removes a file without asking (a packed download, an upload that broke off).
pub async fn discard(vm: &Vm, path: &str) {
    let _ = run(vm, "rm -f -- \"$1\"", &[path], None, SHORT).await;
}

/// Starts an upload into `dir`: answers the temporary file it is written to. With `replace`
/// false, an existing `name` is an error.
pub async fn upload_start(vm: &Vm, dir: &str, name: &str, replace: bool) -> Result<String, String> {
    let target = join(dir, name);
    let tmp = join(dir, &format!(".agora-upload-{}", uuid::Uuid::new_v4().simple()));
    run(
        vm,
        "[ -d \"$1\" ] || { echo 'no such folder' >&2; exit 2; }
         if [ \"$4\" != 1 ] && [ -e \"$2\" ]; then echo 'a file of that name is already there' >&2; exit 3; fi
         [ ! -d \"$2\" ] || { echo 'a folder of that name is already there' >&2; exit 3; }
         : > \"$3\"",
        &[dir, &target, &tmp, if replace { "1" } else { "0" }],
        None,
        SHORT,
    )
    .await
    .map_err(plain)?;
    Ok(tmp)
}

/// Appends a chunk of an upload.
pub async fn upload_chunk(vm: &Vm, tmp: &str, data: &[u8]) -> Result<(), String> {
    run(vm, "cat >> \"$1\"", &[tmp], Some(data), Duration::from_secs(120)).await.map(|_| ()).map_err(plain)
}

/// Puts the finished upload in its place.
pub async fn upload_finish(vm: &Vm, tmp: &str, target: &str) -> Result<(), String> {
    run(vm, "mv -f -- \"$1\" \"$2\"", &[tmp, target], None, SHORT).await.map(|_| ()).map_err(plain)
}

pub async fn make_dir(vm: &Vm, path: &str) -> Result<(), String> {
    run(vm, "mkdir -- \"$1\"", &[path], None, SHORT).await.map(|_| ()).map_err(plain)
}

/// Moves or renames; an existing `to` is an error.
pub async fn rename(vm: &Vm, from: &str, to: &str) -> Result<(), String> {
    run(
        vm,
        "[ -e \"$1\" ] || [ -L \"$1\" ] || { echo 'no such file' >&2; exit 2; }
         if [ -e \"$2\" ] || [ -L \"$2\" ]; then echo 'something of that name is already there' >&2; exit 3; fi
         mv -- \"$1\" \"$2\"",
        &[from, to],
        None,
        Duration::from_secs(600),
    )
    .await
    .map(|_| ())
    .map_err(plain)
}

/// Deletes a file or a folder with everything in it.
pub async fn delete(vm: &Vm, path: &str) -> Result<(), String> {
    if path.trim_end_matches('/').is_empty() {
        return Err("the whole file system can't be deleted".into());
    }
    run(vm, "rm -rf -- \"$1\"", &[path], None, Duration::from_secs(600)).await.map(|_| ()).map_err(plain)
}

/// A text file's content (up to [`MAX_TEXT`], UTF-8).
pub async fn read_text(vm: &Vm, path: &str) -> Result<String, String> {
    match what(vm, path).await? {
        What::Dir => return Err("that is a folder".into()),
        What::File(n) if n > MAX_TEXT => return Err(format!("it is too large to show here ({} KiB at most): download it", MAX_TEXT / 1024)),
        What::File(_) => {}
    }
    let out = run(vm, "cat -- \"$1\"", &[path], None, SHORT).await.map_err(plain)?;
    String::from_utf8(out).map_err(|_| "it isn't a text file: download it".to_string())
}

/// Writes a text file (made if it isn't there; its permissions stay when it is).
pub async fn write_text(vm: &Vm, path: &str, content: &str) -> Result<(), String> {
    run(vm, "[ ! -d \"$1\" ] || { echo 'that is a folder' >&2; exit 3; }; cat > \"$1\"", &[path], Some(content.as_bytes()), SHORT)
        .await
        .map(|_| ())
        .map_err(plain)
}

/// `Content-Disposition` for a download of `name` (ASCII fallback and the UTF-8 name).
pub fn disposition(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' || c == ' ' { c } else { '_' }).collect();
    let encoded: String = name
        .bytes()
        .map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") })
        .collect();
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listings() {
        let out = b"/home/agora/projects\nd\td\t4096\t1764600000.123\t755\tsrc\0f\tf\t12\t1764600001.0\t644\tREADME.md\0l\td\t7\t1764600002.0\t777\tlinked\0f\tf\t3\t1764600003.0\t600\ta\ttab.txt\0d\td\t4096\t1.0\t700\t.git\0";
        let l = parse_listing(out);
        assert_eq!(l.path, "/home/agora/projects");
        assert!(!l.truncated);
        let names: Vec<&str> = l.entries.iter().map(|e| e.name.as_str()).collect();
        // folders (and links to folders) first, then by name, ignoring case
        assert_eq!(names, [".git", "linked", "src", "a\ttab.txt", "README.md"]);
        let readme = l.entries.iter().find(|e| e.name == "README.md").unwrap();
        assert_eq!((readme.kind, readme.size, readme.modified, readme.mode.as_str()), ("file", 12, 1764600001, "644"));
        assert!(l.entries.iter().find(|e| e.name == "linked").unwrap().to_dir);
        assert_eq!(parse_listing(b"/empty\n").entries.len(), 0);
    }

    #[test]
    fn paths_and_names() {
        assert!(check_path("/home/agora").is_ok());
        assert!(check_path("home").is_err() && check_path("/a\0b").is_err());
        assert!(check_name("notes.txt").is_ok());
        for bad in ["", ".", "..", "a/b"] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert_eq!(join("/", "etc"), "/etc");
        assert_eq!(join("/home/agora", "x"), "/home/agora/x");
    }

    #[test]
    fn dispositions() {
        assert_eq!(disposition("report.pdf"), "attachment; filename=\"report.pdf\"; filename*=UTF-8''report.pdf");
        assert_eq!(disposition("Übersicht \"neu\".txt"), "attachment; filename=\"_bersicht _neu_.txt\"; filename*=UTF-8''%C3%9Cbersicht%20%22neu%22.txt");
    }
}
