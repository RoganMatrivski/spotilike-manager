use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    process::Stdio,
    sync::Arc,
};

use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{Mutex, mpsc},
};
use topcoat::{
    Result,
    context::{Cx, context},
    router::{Slot, content::Form, error::bad_request, href, layout, module_router, page, query_params},
    view::{View, ViewExt, emit, live, view},
};

#[tokio::main]
async fn main() {
    let router = module_router!().with(JobLock(Arc::new(Mutex::new(())))).build();
    topcoat::start(router).await.unwrap();
}

/// Only one script runs at a time, so two jobs never rewrite the same files.
struct JobLock(Arc<Mutex<()>>);

/// Library folders from `LIBRARY_DIRS` (comma-separated), each named by its last path segment.
fn roots() -> Vec<(String, PathBuf)> {
    let dirs = std::env::var("LIBRARY_DIRS").unwrap_or_else(|_| "/data/music,/data/downloads".into());
    dirs.split(',')
        .map(|d| PathBuf::from(d.trim()))
        .filter_map(|d| Some((d.file_name()?.to_string_lossy().into_owned(), d)))
        .collect()
}

/// Maps `"<root name>/<sub path>"` to a directory inside that library root.
fn locate(rel: &str) -> Result<PathBuf> {
    let (name, sub) = rel.split_once('/').unwrap_or((rel, ""));
    let (_, root) = roots().into_iter().find(|(n, _)| n == name).ok_or_else(|| bad_request("unknown library folder"))?;
    resolve(&root, sub)
}

fn script(name: &str) -> PathBuf {
    let dir = std::env::var_os("SCRIPTS_DIR").map_or_else(|| "/app/scripts".into(), PathBuf::from);
    dir.join(name)
}

/// Resolves a user-supplied relative path to a directory inside `root`.
/// Rejects `..`, absolute paths and symlinks that escape the library.
fn resolve(root: &Path, rel: &str) -> Result<PathBuf> {
    let root = std::fs::canonicalize(root)?;
    let path = std::fs::canonicalize(root.join(rel.trim_start_matches('/')))
        .map_err(|_| bad_request("no such directory"))?;
    if !path.starts_with(&root) || !path.is_dir() {
        return Err(bad_request("directory is outside the music library").into());
    }
    Ok(path)
}

/// Sorted names of the entries in `dir`, split into (directories, files).
fn list(dir: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_dir() { dirs.push(name) } else { files.push(name) }
    }
    dirs.sort();
    files.sort();
    Ok((dirs, files))
}

#[layout]
async fn shell(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    Ok(view! {
        <!DOCTYPE html>
        <html>
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1">
                <title>"Spotilike manager"</title>
                <style>
                    "body { font-family: system-ui, sans-serif; max-width: 60rem; margin: 1rem auto; padding: 0 1rem; }
                    pre { background: #111; color: #ddd; padding: 1rem; overflow-x: auto; white-space: pre-wrap; }
                    form { margin: .5rem 0; } li { margin: .15rem 0; }
                    table { border-collapse: collapse; } td, th { text-align: left; padding: .2rem .6rem .2rem 0; }
                    .bad { color: #c62828; }"
                </style>
                topcoat::dev::script()
            </head>
            <body>
                <h1><a href=(href!(home))>"Spotilike manager"</a></h1>
                <p><a href=(href!(check))>"Find albums that need fixing"</a></p>
                (slot)
            </body>
        </html>
    })
}

#[query_params(error = redirect("?"))]
struct BrowseQuery {
    dir: Option<String>,
}

#[page]
async fn home(cx: &Cx) -> Result<impl View> {
    let rel = query_params::<BrowseQuery>(cx)?.dir.clone().unwrap_or_default();
    let rel = rel.trim_matches('/').to_owned();
    let (dirs, files) = if rel.is_empty() {
        (roots().into_iter().map(|(name, _)| name).collect(), Vec::new())
    } else {
        list(&locate(&rel)?)?
    };
    let prefix = if rel.is_empty() { String::new() } else { format!("{rel}/") };
    let parent = rel.rsplit_once('/').map_or("", |(p, _)| p).to_owned();
    // Folders already in music, offered as suggestions for where a download goes.
    let can_move = rel.contains('/') && !rel.starts_with("music/");
    let probed = probe_all(&if rel.is_empty() { PathBuf::new() } else { locate(&rel)? }, &files).await;
    let problems = issues(&probed);
    let music_dirs = if can_move { locate("music").and_then(|m| list(&m)).map(|(d, _)| d).unwrap_or_default() } else { Vec::new() };

    Ok(view! {
        <h2>"/" (rel.as_str())</h2>
        if !rel.is_empty() {
            <p>
                <a href=(href!(home).query([("dir", parent.as_str())]))>"⬑ up"</a>
                " · "
                <a href=(href!(check).query([("dir", rel.as_str())]))>"check this folder for problems"</a>
            </p>
        }
        <ul class="bad">
            for problem in &problems {
                <li>(problem.as_str())</li>
            }
        </ul>
        // Actions need a folder below a library root, never a whole library at once.
        if rel.contains('/') {

            <form method="post" action=(href!(run))>
                <input type="hidden" name="dir" value=(rel.as_str())>
                <input type="hidden" name="action" value="opus">
                <button>"Convert FLAC → Opus (and re-encode existing Opus to 160k)"</button>
            </form>

            <form method="post" action=(href!(run))>
                <input type="hidden" name="dir" value=(rel.as_str())>
                <input type="hidden" name="action" value="unify">
                <input name="artist" placeholder="Various Artists">
                <label><input type="checkbox" name="dry_run" value="1" checked="">" dry run"</label>
                " "
                <label><input type="checkbox" name="force" value="1">" force (retag every file, even if not split)"</label>
                " "
                <button>"Unify album artist"</button>
            </form>
        }
        if can_move {
            <form method="post" action=(href!(move_to_music))>
                <input type="hidden" name="dir" value=(rel.as_str())>
                "music/ "
                <input name="dest" list="music-dirs" placeholder="Artist or label folder" required="">
                <datalist id="music-dirs">
                    for name in &music_dirs {
                        <option value=(name.as_str())></option>
                    }
                </datalist>
                " "
                <button>"Move this folder to music"</button>
            </form>
        }
        <ul>
            for name in &dirs {
                <li>"📁 " <a href=(href!(home).query([("dir", format!("{prefix}{name}"))]))>(name.as_str())</a></li>
            }
        </ul>
        if !probed.is_empty() {
            <table>
                <tr><th>"File"</th><th>"Format"</th><th>"Artist"</th><th>"Album artist"</th><th>"Album"</th></tr>
                for (name, tags) in &probed {
                    <tr>
                        <td>(name.as_str())</td>
                        match tags {
                            Some(t) => {
                                <td>(t.codec.as_str())</td>
                                <td>(t.artist.as_str())</td>
                                <td>(t.album_artist.as_str())</td>
                                <td>(t.album.as_str())</td>
                            }
                            None => <td>"not audio"</td>,
                        }
                    </tr>
                }
            </table>
        }
    })
}

/// Scans every folder below `?dir=` (or all libraries) and lists the ones the
/// scripts can fix, streaming results as it goes.
#[page("./check")]
async fn check(cx: &Cx) -> Result<impl View> {
    let rel = query_params::<BrowseQuery>(cx)?.dir.clone().unwrap_or_default();
    let rel = rel.trim_matches('/').to_owned();
    let mut stack = if rel.is_empty() { roots() } else { vec![(rel.clone(), locate(&rel)?)] };
    stack.reverse();

    Ok(view! {
        <h2>"Needs fixing: /" (rel.as_str())</h2>
        (live! {
            let mut found: Vec<(String, Vec<String>)> = Vec::new();
            let mut scanned = 0;
            emit! { <p>"Scanning…"</p> }?;
            // shortcut: probes files one at a time; parallelise if a full-library scan is too slow.
            loop {
                let next = stack.pop();
                let status = match &next {
                    Some((rel, path)) => {
                        let (dirs, files) = list(path)?;
                        stack.extend(dirs.iter().rev().map(|d| (format!("{rel}/{d}"), path.join(d))));
                        let problems = issues(&probe_all(path, &files).await);
                        scanned += 1;
                        if !problems.is_empty() {
                            found.push((rel.clone(), problems));
                        }
                        format!("Scanned {scanned} folders, now in {rel}…")
                    }
                    None => format!("Done: scanned {scanned} folders, {} need fixing.", found.len()),
                };
                let token = emit! {
                    <p>(status.as_str())</p>
                    <ul>
                        for (dir, problems) in &found {
                            <li>
                                <a href=(href!(home).query([("dir", dir.as_str())]))>(dir.as_str())</a>
                                <ul class="bad">
                                    for problem in problems {
                                        <li>(problem.as_str())</li>
                                    }
                                </ul>
                            </li>
                        }
                    </ul>
                }?;
                if next.is_none() {
                    break Ok(token);
                }
            }
        })
    })
}

#[derive(Default, Debug, PartialEq)]
struct Tags {
    codec: String,
    artist: String,
    album_artist: String,
    album: String,
}

/// Reads `ffprobe -of default` output, matching the tag names album-unify.sh reads.
fn parse_probe(out: &str) -> Tags {
    let mut tags = Tags::default();
    for line in out.lines() {
        let line = line.strip_prefix("TAG:").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else { continue };
        let slot = match key.to_lowercase().as_str() {
            "codec_name" => &mut tags.codec,
            "artist" => &mut tags.artist,
            "album_artist" | "albumartist" | "album artist" => &mut tags.album_artist,
            "album" => &mut tags.album,
            _ => continue,
        };
        if slot.is_empty() {
            *slot = value.to_owned();
        }
    }
    tags
}

/// Tags of the first audio stream, or `None` for files without audio (covers, logs, …).
async fn probe(path: &Path) -> Option<Tags> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "a:0"])
        .args(["-show_entries", "stream=codec_name:stream_tags:format_tags"])
        .args(["-of", "default=noprint_wrappers=1"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    let tags = parse_probe(&String::from_utf8_lossy(&out.stdout));
    (!tags.codec.is_empty()).then_some(tags)
}

async fn probe_all(dir: &Path, files: &[String]) -> Vec<(String, Option<Tags>)> {
    let mut out = Vec::new();
    for name in files {
        out.push((name.clone(), probe(&dir.join(name)).await));
    }
    out
}

/// Problems the two scripts fix: leftover FLAC files, and an album whose
/// tracks disagree on album artist (falling back to artist, like album-unify.sh).
fn issues(files: &[(String, Option<Tags>)]) -> Vec<String> {
    let mut out = Vec::new();
    let flac = files.iter().filter(|(name, _)| name.to_lowercase().ends_with(".flac")).count();
    if flac > 0 {
        out.push(format!("{flac} FLAC file(s) to convert"));
    }
    let mut albums: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for tags in files.iter().filter_map(|(_, t)| t.as_ref()).filter(|t| !t.album.is_empty()) {
        let artist = if tags.album_artist.is_empty() { &tags.artist } else { &tags.album_artist };
        albums.entry(&tags.album).or_default().insert(artist);
    }
    for (album, artists) in albums.into_iter().filter(|(_, a)| a.len() > 1) {
        let list = artists.into_iter().collect::<Vec<_>>().join(", ");
        out.push(format!("\"{album}\" is split across album artists: {list}"));
    }
    out
}

#[derive(Deserialize)]
struct RunForm {
    dir: String,
    action: String,
    artist: Option<String>,
    dry_run: Option<String>,
    force: Option<String>,
}

#[page(POST "./run")]
async fn run(cx: &Cx, Form(input): Form<RunForm>) -> Result<impl View> {
    if !input.dir.trim_matches('/').contains('/') {
        return Err(bad_request("pick a folder inside a library, not the whole library").into());
    }
    let dir = locate(input.dir.trim_matches('/'))?;

    // `"$@" 2>&1` merges stderr into stdout without re-quoting any argument.
    let mut cmd = Command::new("bash");
    cmd.args(["-c", r#""$@" 2>&1"#, "job", "bash"]);
    match input.action.as_str() {
        "opus" => {
            cmd.arg(script("flac-to-opus.sh")).arg(&dir);
        }
        "unify" => {
            let artist = input.artist.as_deref().map(str::trim).filter(|a| !a.is_empty());
            cmd.arg(script("album-unify.sh"))
                .args(["-a", artist.unwrap_or("Various Artists")]);
            if input.force.is_some() {
                cmd.arg("--force");
            }
            cmd.arg("--");
            for entry in std::fs::read_dir(&dir)? {
                cmd.arg(entry?.path());
            }
            cmd.env("DRY_RUN", if input.dry_run.is_some() { "1" } else { "0" });
        }
        _ => return Err(bad_request("unknown action").into()),
    }

    let back = href!(home).query([("dir", input.dir.clone())]);
    let Ok(guard) = context::<JobLock>(cx).0.clone().try_lock_owned() else {
        return Ok(view! {
            <p>"Another job is still running. Try again when it finishes."</p>
            <p><a href=(back)>"Back"</a></p>
        }
        .boxed());
    };

    // The job runs in its own task, so closing the tab never kills a half-done
    // conversion; the page only watches the output.
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        let _guard = guard;
        let status = run_job(cmd, &tx).await;
        let _ = tx.send(match status {
            Ok((status, 0)) => format!("== finished: {status} (no output: nothing needed changing)"),
            Ok((status, _)) => format!("== finished: {status}"),
            Err(error) => format!("== failed to run: {error}"),
        });
    });

    Ok(view! {
        <h2>(input.action.as_str()) ": " (input.dir.as_str())</h2>
        (live! {
            // shortcut: re-sends the whole log on every line; fine for album-sized output.
            let mut log = String::new();
            emit! { <pre>"Starting…"</pre> }?;
            while let Some(line) = rx.recv().await {
                log.push_str(&line);
                log.push('\n');
                emit! { <pre>(log.as_str())</pre> }?;
            }
            emit! { <pre>(log.as_str())</pre> <p><a href=(back)>"Back to folder"</a></p> }
        })
    }
    .boxed())
}

#[derive(Deserialize)]
struct MoveForm {
    dir: String,
    dest: String,
}

#[page(POST "./move")]
async fn move_to_music(cx: &Cx, Form(input): Form<MoveForm>) -> Result<impl View> {
    let rel = input.dir.trim_matches('/');
    if !rel.contains('/') || rel.starts_with("music/") {
        return Err(bad_request("only folders inside downloads can be moved to music").into());
    }
    let src = locate(rel)?;
    let dest = input.dest.trim().trim_matches('/').to_owned();

    // A running script may be writing into this folder, so wait for it.
    let Ok(_guard) = context::<JobLock>(cx).0.try_lock() else {
        return Err(bad_request("a job is still running; move the folder when it finishes").into());
    };
    let target = move_into(&src, &locate("music")?, &dest)?;
    let name = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let new_rel = format!("music/{dest}/{name}");

    Ok(view! {
        <p>"Moved to " <a href=(href!(home).query([("dir", new_rel.clone())]))>(new_rel.as_str())</a></p>
    })
}

/// Moves the directory `src` to `<music>/<dest>/<src name>`. Never overwrites.
fn move_into(src: &Path, music: &Path, dest: &str) -> Result<PathBuf> {
    let dest_path = Path::new(dest);
    if dest.is_empty() || !dest_path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(bad_request("destination must be a folder inside music, like \"Artist\"").into());
    }
    let parent = music.join(dest_path);
    std::fs::create_dir_all(&parent)?;
    // Catches a destination that is a symlink leading out of the library.
    resolve(music, dest)?;
    let target = parent.join(src.file_name().ok_or_else(|| bad_request("nothing to move"))?);
    if target.exists() {
        return Err(bad_request(format!("{} already exists in music", target.display())).into());
    }
    std::fs::rename(src, &target)?;
    Ok(target)
}

/// Runs `cmd`, forwarding each output line; returns the exit status and line count.
async fn run_job(mut cmd: Command, tx: &mpsc::UnboundedSender<String>) -> std::io::Result<(std::process::ExitStatus, usize)> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    let mut count = 0;
    while let Some(line) = lines.next_line().await? {
        count += 1;
        let _ = tx.send(line);
    }
    Ok((child.wait().await?, count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_stays_inside_root() {
        let base = std::env::temp_dir().join(format!("spotilike-test-{}", std::process::id()));
        let root = base.join("music");
        std::fs::create_dir_all(root.join("Artist/Album")).unwrap();
        std::fs::create_dir_all(base.join("secret")).unwrap();

        assert!(resolve(&root, "").is_ok());
        assert!(resolve(&root, "Artist/Album").is_ok());
        assert!(resolve(&root, "/Artist").is_ok());
        assert!(resolve(&root, "../secret").is_err());
        assert!(resolve(&root, "Artist/../../secret").is_err());
        assert!(resolve(&root, "missing").is_err());

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn parse_probe_reads_first_value_of_each_tag() {
        let out = "codec_name=opus\nTAG:ARTIST=A\nTAG:album_artist=AA\nTAG:ALBUM=X\nTAG:artist=ignored\n";
        let tags = parse_probe(out);
        assert_eq!(tags, Tags { codec: "opus".into(), artist: "A".into(), album_artist: "AA".into(), album: "X".into() });
    }

    #[test]
    fn issues_flags_flac_and_split_albums_only() {
        let t = |artist: &str, aa: &str, album: &str| Some(Tags { codec: "opus".into(), artist: artist.into(), album_artist: aa.into(), album: album.into() });
        let split = [("1.opus".to_owned(), t("A", "", "X")), ("2.opus".to_owned(), t("B", "", "X")), ("c.jpg".to_owned(), None)];
        assert_eq!(issues(&split), ["\"X\" is split across album artists: A, B"]);

        let fixed = [("1.opus".to_owned(), t("A", "VA", "X")), ("2.opus".to_owned(), t("B", "VA", "X"))];
        assert!(issues(&fixed).is_empty());

        let flac = [("1.FLAC".to_owned(), t("A", "", "X"))];
        assert_eq!(issues(&flac), ["1 FLAC file(s) to convert"]);
    }

    #[test]
    fn move_into_music_never_overwrites_or_escapes() {
        let base = std::env::temp_dir().join(format!("spotilike-move-test-{}", std::process::id()));
        let music = base.join("music");
        let album = base.join("downloads/complete/Album");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::create_dir_all(&music).unwrap();
        std::fs::write(album.join("01.opus"), "x").unwrap();

        for bad in ["", "..", "../x", "Artist/../..", "/etc"] {
            assert!(move_into(&album, &music, bad).is_err(), "{bad}");
        }
        let moved = move_into(&album, &music, "Artist").unwrap();
        assert!(moved.join("01.opus").exists() && !album.exists());

        // A second album with the same name must not replace the first.
        std::fs::create_dir_all(&album).unwrap();
        assert!(move_into(&album, &music, "Artist").is_err());
        assert!(album.exists() && moved.join("01.opus").exists());

        std::fs::remove_dir_all(&base).unwrap();
    }
}
