# spotilike-manager

A small web UI for the `spotilike` music stack. Browse `/data/music` and `/data/downloads`,
open an album folder, and run the fix-up scripts on it, with the output streamed live to the page.
No more `docker exec`.

- **Convert FLAC → Opus** runs `scripts/flac-to-opus.sh <album dir>`
- **Unify album artist** runs `scripts/album-unify.sh -a <artist> -- <album dir>/*`
  (dry run is ticked by default). Normally it only touches albums split across album
  artists; tick **force** to set the album artist on every file regardless.
- **Move this folder to music** (download folders only) moves the album to
  `music/<artist or label>/<album>`. It suggests existing music folders, never overwrites
  an album that's already there, and waits until no job is running.
- **Find albums that need fixing** (`/check`, or "check this folder" on any folder) scans
  for leftover FLAC files and albums split across album artists, listing results as it goes.
- Album folders show each file's format, artist, album artist and album, read with `ffprobe`.

Jobs only run on a folder inside a library, never on a whole library. Only one job runs at a time. A job keeps running if you close the tab.

## Deploy (add to the spotilike compose)

```yaml
  manager:
    build: https://github.com/<you>/spotilike-manager.git   # or an image you pushed
    container_name: spotilike-manager
    restart: unless-stopped
    volumes:
      - media:/data
    networks:
      - traefik
    labels:
      - traefik.enable=true
      - traefik.http.services.spotilike-manager.loadbalancer.server.port=3000
```

The app has **no login**. Keep it on a private entrypoint, or put a Traefik
`basicauth` middleware in front of it.

Environment (defaults are set in the Dockerfile): `LIBRARY_DIRS=/data/music,/data/downloads`
(comma-separated, each shown by its folder name),
`SCRIPTS_DIR=/app/scripts`, `HOST=0.0.0.0`, `PORT=3000`. The container runs as `1001:1001`,
like the rest of the stack.

## Develop

```sh
cargo test
docker build -t spotilike-manager:dev .
docker run --rm -p 3000:3000 -v spotilike_media:/data spotilike-manager:dev
```

The scripts need Linux `bash` and `ffmpeg`, so test jobs in the container, not on Windows.

## How topcoat works (using this app as the example)

[topcoat](https://github.com/tokio-rs/topcoat) is a server-rendered Rust web framework.
You write HTML in Rust, the server renders it, and the browser gets plain HTML.
It is 0.x, so `Cargo.toml` pins `=0.12.1`.

Everything is in [`src/main.rs`](src/main.rs):

1. **Starting the server.** `topcoat::start(router)` serves on `HOST`/`PORT`.
   `module_router!()` builds routes from the module tree: the crate root is `/`,
   `mod foo` would be `/foo`.
   `.with(JobLock(..))` stores a shared value, which handlers read with `context::<JobLock>(cx)`.
2. **Layouts.** `#[layout] async fn shell(cx, slot)` wraps every page in its module.
   `(slot)` is where the page goes. Don't name a layout or page `root` or after another
   item: the macros generate a type with the function's name.
3. **Pages.** `#[page] async fn home(cx: &Cx) -> Result<impl View>` serves `GET /`.
   `#[page(POST "./run")]` serves `POST /run`. A second argument is a request extractor,
   for example `Form(input): Form<RunForm>`, which reads a normal HTML form post.
4. **Query strings.** `#[query_params] struct BrowseQuery { dir: Option<String> }` and
   `query_params::<BrowseQuery>(cx)?`. `error = redirect("?")` clears a bad query.
5. **`view!`.** It's HTML with Rust in it. Text goes in quotes (`"Back"`), values go in
   parentheses (`(name.as_str())`, which is escaped), and `if` and `for` work inline.
   Boolean attributes are written `checked=""`. `view!` moves its captures, so build owned
   values (for example `format!`) before using them inside it.
6. **Links.** `href!(home).query([("dir", ...)])` builds a URL from the handler's name,
   so links don't break if you move routes.
7. **Errors.** Return `Err(bad_request("...").into())`. `?` works on `std::io::Error`.
   Two branches that return different views need `.boxed()` (from `ViewExt`).
8. **Streaming with `live!` and `emit!`.** In the run page, `live! { ... }` is an async
   block inside the HTML. Each `emit! { ... }` replaces that region in the browser while
   the response is still streaming. No JavaScript or websocket is needed for this.
   The script runs in a `tokio::spawn` task and sends lines over a channel, and the page reads them.
   That is why closing the tab doesn't stop a conversion.

Topcoat also has things this app does not use: signals and `$(...)` client handlers,
`#[shard]` partial re-renders, websockets, SSE, htmx integration, assets and Tailwind.
The [examples folder](https://github.com/tokio-rs/topcoat/tree/main/examples) is the
quickest way to learn them (`live`, `htmx`, `sse` and `path-query-params` are closest to this app).
