use std::{
    path::{Path, PathBuf},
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

fn music_root() -> PathBuf {
    std::env::var_os("MUSIC_DIR").map_or_else(|| "/data/music".into(), PathBuf::from)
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
    let (dirs, files) = list(&resolve(&music_root(), &rel)?)?;
    let prefix = if rel.is_empty() { String::new() } else { format!("{rel}/") };
    let parent = rel.rsplit_once('/').map_or("", |(p, _)| p).to_owned();

    Ok(view! {
        <h2>"/" (rel.as_str())</h2>
        if !rel.is_empty() {
            <p><a href=(href!(home).query([("dir", parent.as_str())]))>"⬑ up"</a></p>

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
    let dir = resolve(&music_root(), &input.dir)?;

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
}
