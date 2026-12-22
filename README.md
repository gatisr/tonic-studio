# Tonic Studio

Local text-to-speech for your home lab, powered by [Supertonic 3](https://huggingface.co/supertone-oss-archive/supertonic-3). One container gives you a fast speech API for Home Assistant announcements (compatible with `supertonic serve` and the OpenAI Speech API) and a web **Studio** that turns long texts and e-books (`.epub`, `.docx`, `.txt`, `.md` or pasted text) into MP3 audiobooks with chapters. Everything runs on your own CPU, with no cloud or account. By default, Home Assistant requests go before document work, so announcements stay fast while a long book is converting.

The speech itself comes from the Supertonic engine. Want to hear it first? Try it at [tts.zedsam.com](https://tts.zedsam.com), where everything runs in your browser, with nothing to install.

![Tonic Studio: document form, a book converting, phone layout](img/hero.webp)

## Install (Docker Compose)

```yaml
services:
  tonic-studio:
    image: ghcr.io/gatisr/tonic-studio:latest
    container_name: tonic-studio
    restart: unless-stopped
    ports:
      - "7788:7788"
    volumes:
      - ./models:/models   # ~400 MB, downloaded on first start
      - ./data:/data       # job queue, custom voices
      - ./output:/output   # finished MP3s
    environment:
      PUID: 1000           # the app runs as this user/group and owns the folders above
      PGID: 1000           # (`id -u` / `id -g` on the host); never as root
      DEFAULT_LANG: en     # Studio defaults; more settings in the README
      DEFAULT_VOICE: M3
      # ALLOWED_HOSTS: tts.example.com  # only if you open it by a public name (see Security)
    # Optional resource limits
    # mem_limit: 3g
    # cpus: "4"
```

This is the same as [`docker-compose.yml`](docker-compose.yml) in this repo.

Save it as `docker-compose.yml` and run `docker compose up -d`.

**First start** downloads about 400 MB of model files into `models`, which can take a few minutes. The Studio already opens meanwhile, and `docker logs -f tonic-studio` shows the download progress. Files already present are never downloaded again, so offline hosts can copy them in themselves (see `MODEL_URL` under [More options](#more-options)). The image has a built-in health check: the container shows *healthy* once the models are loaded.

**Update:** `docker compose pull && docker compose up -d`. The job queue, custom voices, text rules and models stay in the mounted folders.

The image is multi-arch (`linux/amd64`, `linux/arm64`), so it also runs on a Raspberry Pi 4/5 and other ARM hosts.

## Open the Studio

Go to **http://&lt;host&gt;:7788** (for example `http://192.168.1.10:7788`).

Paste text or drop a file, pick a voice and language, and start. You can listen while it converts, then play the result in the browser or download it as one MP3 with chapters or a ZIP of chapter files.

<details>
<summary><b>More screenshots</b></summary>

**Text rules**, with a live "Try it":

![Text rules editor](img/rules.webp)

**Activity**, every API call with its client and timing:

![Activity log](img/activity.webp)

</details>

## Connect Home Assistant

1. Install the [Tonic TTS integration](https://github.com/gatisr/ha-tonic-tts) (`gatisr/ha-tonic-tts`) in Home Assistant.
2. When it asks for the server, enter `http://<host>:7788`. The Studio's **About** page shows this address with copy buttons.
3. Test it: `http://<host>:7788/v1/health` should show `"status":"ok"`.

**Optional: the Studio inside Home Assistant.** Add a *Webpage* dashboard (Settings → Dashboards → Add dashboard → Webpage) with the URL `http://<host>:7788/`. Browsers block an `http://` page inside an `https://` Home Assistant, so if you open Home Assistant over HTTPS, serve the Studio over HTTPS too (for example through your reverse proxy).

## Security

There is no login. Keep it on your local network and do not expose port 7788 to the internet: anyone who can reach the port can use it.

Other websites cannot use the Studio through your browser: requests from other sites or other ports can only synthesize speech. The server also only answers to IP addresses and local names (`localhost`, any single-word name like `nas`, `*.local`, `*.lan`, `*.home.arpa`, `*.internal`, `*.localhost`), which blocks DNS-rebinding attacks. If you reach it through any other name, for example `tts.example.com` behind a reverse proxy, add that bare name to `ALLOWED_HOSTS` (`ALLOWED_HOSTS: tts.example.com`; `*` turns the check off) and restart; otherwise the browser shows a 403 page naming the host. A reverse proxy must pass the original `Host` header through (Traefik and Caddy do; in nginx add `proxy_set_header Host $host;`), or the Studio can't save anything. Under a sub-path, strip the prefix and open the address with a trailing slash (`https://example.com/tts/`, not `/tts`), or the page loads without styles.

## Engines and voice cloning

The server can run several speech engines. `/api/engines` lists them, `/api/models` sets each engine's model mode (`pinned`, `idle` or `on_demand`), and `/api/stats` reports the CPU and RAM of each engine's worker.

The per-engine CPU/RAM bar and the Whisper settings are always shown in the Studio. Voice cloning needs a cloning engine, for example [Tonic Metal](https://github.com/gatisr/tonic-metal) on a Mac.

- **Three voice kinds:** `/api/engines` gives each engine a `voice_kind`: `styles` (Supertonic styles), `cloned` (cloned voices) or `builtin` (fixed voices, such as VoXtream's). The Voices page groups voices by engine and kind.
- **Several cloning engines:** more than one engine can clone (`cloning` in `/api/engines`). `POST /api/voices` takes an optional `engine` field (default: the first cloning engine) and every voice carries its `engine`. A voice belongs to the engine that made it: its files are in `DATA_DIR/voices/` (OmniVoice-style engines, as before) or `DATA_DIR/voices-<engine>/`.
- **What an engine needs for cloning:** `clone_needs_text` says whether the transcript of the recording (`ref_text`) is required, and `clone_secs` (`{min, max}`) the length of the recording in seconds: a shorter one is rejected with 400, of a longer one only the first `max` seconds are used. The upload itself must always be 2–30 s.
- **Style mixer:** combine 2–4 Supertonic styles with weights into a new style, in the Voices page or with `POST /v1/styles/mix` (`{name, parts:[{style, weight}], overwrite}`).
- **Turning engines on and off:** `PATCH /api/models/{engine}` with `{"enabled": true|false}`; a turned-off engine loads and downloads nothing and its voices are hidden (400 `engine_disabled`). `DELETE /api/models/{engine}/files` also removes its downloaded files for engines that offer it; cloned voices stay. The last engine that is on cannot be turned off.
- **Text rules per engine:** `text_rules` in `/api/models` switches them off for an engine that allows it. Supertonic can run without them, but then it reads numbers and abbreviations poorly.

> [!NOTE]
> Tonic Studio alone (Docker or native) runs only Supertonic; `serve` and the `/v1` API are unchanged apart from the retry behaviour after a failed model load, three additions (the `engine` and `label` fields of `/v1/styles` and `POST /v1/styles/mix`) and two settings that keep the old behaviour until you change them (the Default voice and the text rules switch; see the changelog). The Studio shows one line for each cloning engine that is not installed.

## More options

<details>
<summary><b>Environment variables</b></summary>

All are optional. Invalid or out-of-range values fall back to the default, with a warning in the log.

| Variable | Default | Description |
| --- | --- | --- |
| `PUID` / `PGID` | `1000` | User and group the app runs as (never root); on start the `/models`, `/data` and `/output` folders are handed to them. Must be non-zero numbers, otherwise the container refuses to start. Ignored when the container is started as a non-root `user:` |
| `DEFAULT_LANG` | `en` | Default language in the Studio and for `/v1/audio/speech`. The Studio setting "Default language" (`default_lang` in `/api/settings`) overrides it in the Studio only; `/v1/audio/speech` always uses `DEFAULT_LANG` |
| `DEFAULT_VOICE` | `M3` | Default voice in the Studio and for `/v1/audio/speech`: `M1`–`M5`, `F1`–`F5` or a custom voice (case-sensitive). The Studio setting "Default voice" (`default_voice` in `/api/settings`) overrides it, also for `/v1` requests without `voice` |
| `DEFAULT_STEPS` | `8` | Default quality steps in the Studio for the default engine (1–50; more is slower) |
| `DEFAULT_SPEED` | `1.0` | Default speaking speed in the Studio (0.7–2.0) |
| `DEFAULT_THROTTLE_MS` | `1500` | Default pause between document parts, in ms (0–60000); see CPU load below |
| `ORT_THREADS` | `4` (fewer on smaller CPUs) | CPU threads per speech request; `0` = one per physical core. More than about 4 barely helps |
| `CHUNK_TIMEOUT_SECS` | `120` | Give up on one document part after this many seconds (1–3600) |
| `AUTO_RESUME_JOBS` | `false` | Resume interrupted documents on start (otherwise they come back paused) |
| `KEEP_CHUNK_FILES` | `false` | Keep the per-part MP3s after merging |
| `MODEL_URL` | Supertonic 3 on Hugging Face (pinned version) | Where missing model files are downloaded from on start: `<MODEL_URL>/onnx/…` and `<MODEL_URL>/voice_styles/…`, the layout of the [model repo](https://huggingface.co/supertone-oss-archive/supertonic-3/tree/main). Point it at a mirror with the same files if Hugging Face is unreachable. Empty (`MODEL_URL: ""`) never downloads: put the files into `MODELS_DIR` yourself, or point `MODELS_DIR` at a folder that already has them |
| `PORT` | `7788` | HTTP port inside the container |
| `HOST` | `0.0.0.0` in the image, `127.0.0.1` outside Docker | Bind address |
| `ALLOWED_HOSTS` | | Comma-separated extra host names the server answers to, besides IP addresses and local names (see [Security](#security)); `*` allows any |
| `MODELS_DIR` | `/models` (`./models` outside Docker) | Model files and built-in voices |
| `DATA_DIR` | `/data` (`./data` outside Docker) | Job database, temporary audio, custom voices (`custom_styles/`), custom text rules (`normalizers.json`) |
| `OUTPUT_DIR` | `/output` (`./output` outside Docker) | Finished MP3s |
| `RUST_LOG` | `info,ort=warn` | Log level |

Languages: `ar bg cs da de el en es et fi fr hi hr hu id it ja ko lt lv nl pl pt ro ru sk sl sv tr uk vi na`.

</details>

<details>
<summary><b>CPU load and resource limits</b></summary>

Documents are converted one part at a time, with a pause between parts. Choose the **CPU load** mode when you start a document; you can change it while it runs.

| Mode | Pause | Use when |
| --- | --- | --- |
| Turbo | 0 ms | Fastest; the host has nothing else to do |
| Balanced | 1500 ms | Default; leaves room for other services |
| Quiet | 4000 ms | Keeps the CPU cool and fans quiet |
| Custom | 0–60000 ms | Your own trade-off |

Pausing a document stops the work and uses no CPU. Set the default with `DEFAULT_THROTTLE_MS`.

To cap the container, uncomment `mem_limit` and `cpus` in the compose file. To let Home Assistant and other containers win when the host is busy, you can also add `cpu_shares: 512` (default 1024).

</details>

<details>
<summary><b>Studio features</b></summary>

- **Input.** Paste text, or drop a `.epub`, `.docx`, `.txt` or `.md` file. Chapters come from the EPUB, Word headings (Heading 1/2), Markdown `#`/`##` headings, or `Chapter X` lines (the chapter words of about 25 languages, e.g. *Kapitel 3*, *Глава 4*, apply to any text; add more in the text rules).
- **Queue.** Documents convert one at a time, and the queue survives restarts. Pause, resume, move to front, delete, or save an MP3 of the finished parts and continue later.
- **Listen while converting** from the start or any finished part.
- **Stuck parts.** A part that fails 3 times pauses the document; edit its text and resume, or skip it.
- **Output.** One MP3 with chapters (readable by Apple Books, Audiobookshelf and VLC), plus a ZIP with one file per chapter.
- **API requests first.** Home Assistant requests go before document work (switchable in the Studio).
- **Voices.** Preview any voice from the document form, and import custom Supertonic voice style `.json` files on the Voices page.
- **Text rules.** Per-language rules turn abbreviations, units, numbers and acronyms into words before speaking. Built in: a preview sentence for every language, a few English abbreviations, and a complete Latvian rule set (numbers, dates, units, acronyms) that serves as a worked example; other languages are read as the model reads them until you add rules. Add or change rules for any language in the Studio (Text rules page, with a live "Try it"); they are saved to `DATA_DIR/normalizers.json`.
- **Activity.** The last 500 API calls, kept in memory until restart.

</details>

<details>
<summary><b>Speech API (<code>/v1</code>) examples</b></summary>

The full, always-current API reference is served by the app at **`http://<host>:7788/docs.html`** (OpenAPI spec at `/openapi.json`).

```sh
# Health
curl http://localhost:7788/v1/health

# List voices
curl http://localhost:7788/v1/styles

# WAV (supertonic serve compatible)
curl -X POST http://localhost:7788/v1/tts -H 'Content-Type: application/json' \
  -d '{"text":"Water leak detected in the kitchen.","voice":"M3","lang":"en"}' -o out.wav

# MP3 (OpenAI Speech API compatible; OpenAI voice names such as alloy or nova map to built-in ones)
curl -X POST http://localhost:7788/v1/audio/speech -H 'Content-Type: application/json' \
  -d '{"model":"tts-1","input":"Hello there.","voice":"nova","lang":"en"}' -o speech.mp3

# Import a custom voice
curl -X POST http://localhost:7788/v1/styles/import -F file=@MyVoice.json -F name=MyVoice
```

</details>

<details>
<summary><b>Run without Docker / development</b></summary>

Needs Rust 1.92 or newer. On a Mac this is faster than Docker, which runs inside a Linux VM.

```sh
cargo test
cargo run --release   # models, data and output go to ./models, ./data, ./output
```

It listens on `127.0.0.1` only; set `HOST=0.0.0.0` to let Home Assistant or other machines in.

The web UI is plain HTML/CSS/JS in `static/`, embedded into the binary at build time (no build step). Build the image locally with `docker build -t tonic-studio:dev .`

Browser tests for the UI (Playwright, mock backend, no model needed): `cd e2e && npm install && npx playwright install chromium && npm test`. They start `cargo run --example mock_server` themselves.

</details>

## Links

- Model: [Supertonic 3 on Hugging Face](https://huggingface.co/supertone-oss-archive/supertonic-3)
- Try the engine in your browser: [tts.zedsam.com/lv](https://tts.zedsam.com/lv/)
- Home Assistant integration: [gatisr/ha-tonic-tts](https://github.com/gatisr/ha-tonic-tts)

## License

[MIT](LICENSE). This covers the code; the bundled API reference page uses [Scalar](https://github.com/scalar/scalar) (MIT, see [`static/vendor/LICENSE-scalar.txt`](static/vendor/LICENSE-scalar.txt)); the Supertonic 3 model files, downloaded on first start, have their own license (OpenRAIL, see the [model page](https://huggingface.co/supertone-oss-archive/supertonic-3)).
