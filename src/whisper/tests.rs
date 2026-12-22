use std::io::Cursor;

use serde_json::json;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

use super::wyoming::{encode, read_event};
use super::*;

fn wav(rate: u32, channels: u16, frames: usize) -> Vec<u8> {
    let spec = hound::WavSpec {
        channels,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut buf = Cursor::new(Vec::new());
    let mut w = hound::WavWriter::new(&mut buf, spec).unwrap();
    for i in 0..frames * usize::from(channels) {
        w.write_sample((i % 100) as i16).unwrap();
    }
    w.finalize().unwrap();
    buf.into_inner()
}

fn cfg(kind: &str, url: &str) -> Config {
    Config {
        kind: kind.into(),
        url: url.into(),
        model: "m".into(),
        language: String::new(),
    }
}

#[tokio::test]
async fn frame_round_trip_and_bounds() {
    let bytes = encode("audio-chunk", json!({"rate": 16000}), &[1, 2, 3]);
    let ev = read_event(&mut BufReader::new(&bytes[..])).await.unwrap();
    assert_eq!(
        (ev.kind.as_str(), ev.data["rate"].clone(), ev.payload),
        ("audio-chunk", json!(16000), vec![1, 2, 3])
    );
    let big = b"{\"type\":\"x\",\"payload_length\":999999999}\n";
    assert!(read_event(&mut BufReader::new(&big[..])).await.is_err());
    let long = vec![b'a'; 10_000];
    assert!(read_event(&mut BufReader::new(&long[..])).await.is_err());
}

#[test]
fn resample_lengths_and_identity() {
    let x: Vec<i16> = (0..480).collect();
    assert_eq!(resample(&x, 16_000, 16_000), x);
    let y = resample(&x, 48_000, 16_000);
    assert_eq!(y.len(), 160);
    assert_eq!(y[1], 3);
    assert_eq!(resample(&x, 8_000, 16_000).len(), 960);
}

#[test]
fn wav_decode_mixdown_and_limits() {
    let (m, r) = decode_wav(&wav(8_000, 2, 100)).unwrap();
    assert_eq!((m.len(), r), (100, 8_000));
    assert!(decode_wav(b"nope").is_err());
    assert_eq!(decode_wav(&wav(8_000, 1, 0)).unwrap_err(), "audio is empty");
    assert!(decode_wav(&wav(8_000, 1, 8_000 * (MAX_AUDIO_SECS as usize + 2))).is_err());
}

#[test]
fn patch_validates_and_persists() {
    let db = Db::open_in_memory().unwrap();
    let p = |k: &str, u: &str| Patch {
        whisper_kind: Some(k.into()),
        whisper_url: Some(u.into()),
        ..Default::default()
    };
    assert!(Config::patch(&db, p("wyoming", "http://127.0.0.1:1")).is_err());
    assert!(Config::patch(&db, p("openai", "tcp://127.0.0.1:1")).is_err());
    assert!(Config::patch(&db, p("bogus", "")).is_err());
    assert_eq!(Config::load(&db).kind, "off");
    Config::patch(&db, p("wyoming", "tcp://127.0.0.1:10300")).unwrap();
    assert!(Config::load(&db).configured());
}

#[test]
fn patch_writes_only_sent_keys_and_validates_merged() {
    let db = Db::open_in_memory().unwrap();
    let kind = |k: &str| Patch {
        whisper_kind: Some(k.into()),
        ..Default::default()
    };
    Config::patch(&db, kind("off")).unwrap();
    assert!(db.setting("whisper_url").unwrap().is_none());
    Config::patch(
        &db,
        Patch {
            whisper_url: Some("tcp://h:1".into()),
            ..kind("wyoming")
        },
    )
    .unwrap();
    let cur = Config::load(&db);
    // new kind against the stored url, and a new url against the stored kind
    assert!(kind("openai").validate(&cur).is_err());
    let url = Patch {
        whisper_url: Some("http://h".into()),
        ..Default::default()
    };
    assert!(url.validate(&cur).is_err());
    assert!(Config::patch(&db, url).is_err());
    assert_eq!(Config::load(&db).url, "tcp://h:1");
}

#[tokio::test]
async fn wyoming_error_event_and_bad_data() {
    use tokio::io::BufReader;
    let mut ok = BufReader::new(&b"{\"type\":\"x\",\"data\":null}\n"[..]);
    assert_eq!(read_event(&mut ok).await.unwrap().data, json!({}));
    let mut bad = BufReader::new(&b"{\"type\":\"x\",\"data_length\":3}\nabc"[..]);
    assert!(read_event(&mut bad).await.is_err());
}

#[tokio::test]
async fn fake_wyoming_server() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("tcp://{}", l.local_addr().unwrap());
    tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            let (rd, mut wr) = s.into_split();
            let mut rd = BufReader::new(rd);
            let mut audio = 0;
            loop {
                let Ok(ev) = read_event(&mut rd).await else {
                    break;
                };
                match ev.kind.as_str() {
                    "describe" => wr.write_all(&encode("info", json!({}), &[])).await.unwrap(),
                    "audio-chunk" => audio += ev.payload.len(),
                    "audio-stop" => wr
                        .write_all(&encode(
                            "transcript",
                            json!({"text": format!(" got {audio} ")}),
                            &[],
                        ))
                        .await
                        .unwrap(),
                    _ => {}
                }
            }
        }
    });
    assert_eq!(status(&cfg("wyoming", &url)).await, (true, "ok".into()));
    // 1 s at 8 kHz stereo -> 16000 samples * 2 bytes at 16 kHz mono
    let text = transcribe(&cfg("wyoming", &url), wav(8_000, 2, 8_000), "en")
        .await
        .unwrap();
    assert_eq!(text, "got 32000");
}

#[tokio::test]
async fn fake_openai_server() {
    use axum::{Json, Router, extract::Multipart, routing::post};
    let app = Router::new().route(
        "/v1/audio/transcriptions",
        post(|mut mp: Multipart| async move {
            let mut names = vec![];
            while let Some(f) = mp.next_field().await.unwrap() {
                names.push(f.name().unwrap().to_string());
            }
            Json(json!({"text": names.join(",")}))
        }),
    );
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/audio/transcriptions", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    let c = cfg("openai", &url);
    assert!(status(&c).await.0);
    assert_eq!(
        transcribe(&c, wav(16_000, 1, 1_000), "lv").await.unwrap(),
        "file,model,language"
    );
    let bad = transcribe(&c, b"junk".to_vec(), "").await;
    assert!(matches!(bad, Err(WhisperError::Invalid(_))));
    let dead = cfg("openai", "http://127.0.0.1:1/x");
    assert!(!status(&dead).await.0);
}
