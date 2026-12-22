# Changelog

All notable changes to this project are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [1.5.0] - 2026-12-22

### Added

- **Style mixer:** blend 2–4 Supertonic styles into a new one, on the Voices page or with `POST /v1/styles/mix`.
- **Default voice and language** in Settings. The voice is also used by `/v1` requests that name none; `/v1/audio/speech` keeps `DEFAULT_LANG`.
- **Model memory:** keep the model loaded, unload it when idle, or load it on demand. The status bar shows its state, CPU and RAM, with Load and Unload.
- **Text rules switch.** Without the rules Supertonic reads numbers and abbreviations poorly.
- New Voices page, with readable voice names and your own styles easy to find.

### Added for servers with more engines

Tonic Studio alone, for example in Docker, still runs only Supertonic 3, so it has no voice cloning. [Tonic Metal](https://github.com/gatisr/tonic-metal) 0.2.0 for Apple Silicon Macs is built on this version and adds **OmniVoice** (voice cloning) and **VoXtream3** (72 languages, voice cloning).

- The voice decides which engine speaks. `/api/engines` lists the engines and `/v1/styles` names the `engine`, `kind` and a readable `label` of every voice.
- Engines are turned on deliberately: a new install starts with the default engine only. Turn engines on or off, and delete their downloaded files, in Settings; your cloned voices stay.
- Voice cloning in the Studio and in `/api/voices`. A Whisper server (Wyoming or OpenAI-compatible) can write the transcript of the recording.

### Changed

- A failed model load or download is tried again by itself (after 1 minute, then less often, up to every 15 minutes) instead of only after a restart.

### Changed for projects that embed the crate

`api::serve(config)` is unchanged. Breaking:

- `api::serve_with` takes a `Vec<EngineSpec>` instead of a backend loader; the first engine is the default. `Scheduler::spawn` is now `Scheduler::spawn_with`.
- `SynthBackend::synth` takes `voice: &VoiceData` instead of `style: &Style` (see `voices::style_of`).
- `JobManager::new` takes `engines` instead of `scheduler` and `styles`, and `converting()` also returns the voice. `AppState` has `engines`, `cloned` and `started` instead of `scheduler`.
- New enum variants `SynthError::{Unsupported, ModelLost}` and `StyleKind::Cloned`, and new fields in `ModelInfo` and `MockBackend`.
- The style handlers and types are no longer public in `api::v1`, and `api::studio::delete_voice` is now `api::voices::delete`.

## [1.4.0] - 2026-12-06

### Added

- For projects that embed the crate: `engine::ModelInfo` and `engine::Prepared` hold the steps around the diffusion loop (input checks, duration, noise, trimming), so another backend uses the same math as the built-in one.

## [1.3.0] - 2026-12-06

### Added

- Document progress shows how long the finished parts took to convert, the speed of the speech engine (audio length ÷ conversion time, e.g. "48× real time") and the time including the pauses between parts. Documents that were already partly converted before this update don't show these figures.
- The Activity log shows the length of the audio made by each speech request and how many times faster than real time it was made.
- `RUST_LOG=info,ort=warn,tonic_studio::engine=debug` logs how long each stage of the speech engine took, for every request.
- For projects that embed the crate: `serve_with` starts the server with another speech backend.

### Changed

- The live "× real time" figure of a running document is replaced by the engine speed above, which leaves out the pauses between parts.
- The job database is upgraded on the first start. Older versions can't open it afterwards, so keep a copy of `studio.db` in `DATA_DIR` if you may want to go back.

## [1.2.0] - 2026-12-05

### Changed

- The image is now based on distroless: just glibc, libstdc++ and CA certificates, with no shell or package manager, so it is smaller and has less to patch. Anything that relied on a shell in the container, such as `docker exec … sh`, no longer works.
- The app itself hands `/models`, `/data` and `/output` to `PUID:PGID` and drops root (`--drop-root`, the image's entrypoint), instead of a shell script. The settings and behaviour are the same.
- Text rules come from tonic-text 1.2.0: better reading of math and symbols in the Latvian rules.

## [1.1.0] - 2026-11-29

### Added

- A **Questions** text rule: the model reads "?" like ".", so a yes/no question sounds like a statement. The rule puts the language's question particle in front of it and leaves anything unclear alone. Built in for Latvian, and it can be switched off in the rules editor without losing the word lists.

### Changed

- Text processing (splitting into parts, numbers, text rules, reading EPUB, Word and Markdown files) moved into the shared [tonic-text](https://github.com/gatisr/tonic-text) library.

## [1.0.0] - 2026-11-28

First release.

### Added

- A speech API for Home Assistant and other clients, compatible with `supertonic serve` and the OpenAI Speech API, in WAV or MP3. All 31 Supertonic 3 languages and the 10 built-in voices.
- The Studio: paste text or drop a `.epub`, `.docx`, `.txt` or `.md` file and get one MP3 with chapters, plus a ZIP with one file per chapter.
- A queue that survives restarts: pause, resume, move to front, delete, or save an MP3 of the finished parts and continue later. Listen while it converts, from the start or any finished part.
- Stuck parts: a part that fails 3 times pauses the document, so its text can be edited or skipped.
- CPU load modes (Turbo, Balanced, Quiet, Custom) that set the pause between parts and can be changed while a document runs. API requests go before document work by default.
- Voice previews, and import of custom Supertonic voice style files.
- Per-language text rules for abbreviations, units, numbers and acronyms, with a live "Try it".
- An Activity page with the last 500 API calls, their client and timing.
- Models downloaded on the first start (from a mirror with `MODEL_URL`, or never), a healthcheck, and amd64 and arm64 images.
- The app never runs as root: it runs as `PUID:PGID` (default 1000:1000). It answers only to IP addresses and local names unless `ALLOWED_HOSTS` adds more, and other websites can only synthesize speech through it.
- The API reference at `/docs.html`, generated from the code.

[1.5.0]: https://github.com/gatisr/tonic-studio/releases/tag/v1.5.0
[1.4.0]: https://github.com/gatisr/tonic-studio/releases/tag/v1.4.0
[1.3.0]: https://github.com/gatisr/tonic-studio/releases/tag/v1.3.0
[1.2.0]: https://github.com/gatisr/tonic-studio/releases/tag/v1.2.0
[1.1.0]: https://github.com/gatisr/tonic-studio/releases/tag/v1.1.0
[1.0.0]: https://github.com/gatisr/tonic-studio/releases/tag/v1.0.0
