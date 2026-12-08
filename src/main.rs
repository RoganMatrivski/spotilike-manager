use std::{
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
                    form { margin: .5rem 0; } li { margin: .15rem 0; }"
                </style>
                topcoat::dev::script()
            </head>
            <body>
                <h1><a href=(href!(home))>"Spotilike manager"</a></h1>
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
    let music_dirs = if can_move { locate("music").and_then(|m| list(&m)).map(|(d, _)| d).unwrap_or_default() } else { Vec::new() };

    Ok(view! {
        <h2>"/" (rel.as_str())</h2>
        if !rel.is_empty() {
            <p><a href=(href!(home).query([("dir", parent.as_str())]))>"⬑ up"</a></p>
        }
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
            for name in &files {
                <li>(name.as_str())</li>
            }
        </ul>
    })
}

#[derive(Deserialize)]
struct RunForm {
    dir: String,
    action: String,
    artist: Option<String>,
    dry_run: Option<String>,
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
                .args(["-a", artist.unwrap_or("Various Artists"), "--"]);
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
            Ok(status) => format!("== finished: {status}"),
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

async fn run_job(mut cmd: Command, tx: &mpsc::UnboundedSender<String>) -> std::io::Result<std::process::ExitStatus> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).spawn()?;
    let mut lines = BufReader::new(child.stdout.take().expect("stdout is piped")).lines();
    while let Some(line) = lines.next_line().await? {
        let _ = tx.send(line);
    }
    child.wait().await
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
