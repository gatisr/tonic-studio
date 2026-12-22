//! Wyoming protocol over TCP: JSON header line + data JSON + binary payload per event.
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;

use super::{CONNECT_TIMEOUT, SAMPLE_RATE, STATUS_TIMEOUT, TRANSCRIBE_TIMEOUT};

const VERSION: &str = "1.5.0";
const MAX_HEADER_LINE: usize = 4 * 1024;
const MAX_DATA: usize = 64 * 1024;
const MAX_PAYLOAD: usize = 1024 * 1024;
const CHUNK_SAMPLES: usize = 16_000; // 1 s of audio per audio-chunk
const WIDTH: u32 = 2;
const CHANNELS: u32 = 1;

#[derive(Debug, PartialEq)]
pub struct Event {
    pub kind: String,
    pub data: Value,
    pub payload: Vec<u8>,
}

pub fn encode(kind: &str, data: Value, payload: &[u8]) -> Vec<u8> {
    let d = data.to_string().into_bytes();
    let h = json!({"type": kind, "version": VERSION, "data_length": d.len(), "payload_length": payload.len()});
    [h.to_string().as_bytes(), b"\n", &d, payload].concat()
}

/// Read one event; every length from the peer is bounded.
pub async fn read_event<R: AsyncRead + Unpin>(r: &mut BufReader<R>) -> Result<Event, String> {
    let mut line = Vec::new();
    let n = (&mut *r)
        .take(MAX_HEADER_LINE as u64)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("connection closed".into());
    }
    if line.last() != Some(&b'\n') {
        return Err("event header too long".into());
    }
    let h: Value = serde_json::from_slice(&line).map_err(|e| format!("bad event header: {e}"))?;
    let len = |k: &str, max: usize| match h.get(k).and_then(Value::as_u64) {
        None => Ok(0),
        Some(n) if n as usize <= max => Ok(n as usize),
        Some(_) => Err(format!("{k} too large")),
    };
    let (dl, pl) = (
        len("data_length", MAX_DATA)?,
        len("payload_length", MAX_PAYLOAD)?,
    );
    let data = read_data(&h, dl, r).await?;
    let mut payload = vec![0; pl];
    r.read_exact(&mut payload)
        .await
        .map_err(|e| e.to_string())?;
    let kind = h["type"].as_str().unwrap_or_default().to_string();
    Ok(Event {
        kind,
        data,
        payload,
    })
}

/// Header `data` (when an object) merged with the separate data block.
async fn read_data<R: AsyncRead + Unpin>(
    h: &Value,
    dl: usize,
    r: &mut BufReader<R>,
) -> Result<Value, String> {
    let mut data = match h.get("data") {
        Some(v @ Value::Object(_)) => v.clone(),
        _ => json!({}),
    };
    if dl > 0 {
        let mut b = vec![0; dl];
        r.read_exact(&mut b).await.map_err(|e| e.to_string())?;
        let Ok(Value::Object(x)) = serde_json::from_slice(&b) else {
            return Err("bad event data".into());
        };
        if let Value::Object(m) = &mut data {
            m.extend(x);
        }
    }
    Ok(data)
}

async fn connect(url: &str) -> Result<TcpStream, String> {
    let u = reqwest::Url::parse(url).map_err(|e| e.to_string())?;
    let (host, port) = (u.host_str().ok_or("no host")?, u.port().ok_or("no port")?);
    let addr = format!("{host}:{port}");
    let s = timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
        .await
        .map_err(|_| "connect timed out".to_string())?
        .map_err(|e| format!("connect failed: {e}"))?;
    Ok(s)
}

/// Send `frames`, then read events until one of type `want`.
async fn exchange(
    url: &str,
    frames: Vec<u8>,
    want: &str,
    limit: Duration,
) -> Result<Event, String> {
    let run = async {
        let (rd, mut wr) = connect(url).await?.into_split();
        wr.write_all(&frames).await.map_err(|e| e.to_string())?;
        let mut rd = BufReader::new(rd);
        loop {
            let ev = read_event(&mut rd).await?;
            if ev.kind == want {
                return Ok(ev);
            }
            if ev.kind == "error" {
                let t = ev.data["text"].as_str().unwrap_or("unknown error");
                return Err(format!("Wyoming server error: {t}"));
            }
        }
    };
    timeout(limit, run)
        .await
        .map_err(|_| "Wyoming server timed out".to_string())?
}

pub async fn describe(url: &str) -> Result<(), String> {
    exchange(
        url,
        encode("describe", json!({}), &[]),
        "info",
        STATUS_TIMEOUT,
    )
    .await
    .map(drop)
}

pub async fn transcribe(url: &str, pcm: &[i16], language: &str) -> Result<String, String> {
    let fmt = json!({"rate": SAMPLE_RATE, "width": WIDTH, "channels": CHANNELS});
    let lang = if language.is_empty() {
        json!({})
    } else {
        json!({"language": language})
    };
    let mut out = encode("transcribe", lang, &[]);
    out.extend(encode("audio-start", fmt.clone(), &[]));
    for c in pcm.chunks(CHUNK_SAMPLES) {
        let bytes: Vec<u8> = c.iter().flat_map(|s| s.to_le_bytes()).collect();
        out.extend(encode("audio-chunk", fmt.clone(), &bytes));
    }
    out.extend(encode("audio-stop", json!({}), &[]));
    let ev = exchange(url, out, "transcript", TRANSCRIBE_TIMEOUT).await?;
    Ok(ev.data["text"].as_str().unwrap_or_default().to_string())
}
