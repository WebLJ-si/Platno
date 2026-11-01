//! Finds where the end credits start in the last minutes of a video, so the next-episode card can appear just before
//! them. Only a very confident answer is returned; everything else leaves the card on its default timing.
//! Credits are recognised by what they look like: a dark picture with small, sparse bright text that holds to the end.
use crate::{db, playback, App};
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use tokio::process::Command;

const WIDTH: usize = 128;
const HEIGHT: usize = 72;
const FPS: f64 = 2.0;
const WINDOW_SECONDS: f64 = 240.0;
/// Credits that start earlier than this before the end are not trusted: the card keeps its default timing.
const MAX_CREDITS_SECONDS: f64 = 180.0;
const MIN_CREDITS_SECONDS: f64 = 20.0;
const MIN_VIDEO_SECONDS: f64 = 600.0;
const TRAILING_SHARE: f64 = 0.92;

#[derive(Deserialize)]
pub struct CreditsQuery {
    path: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Frame {
    /// Dark picture with a little bright text: what scrolling credits look like.
    Text,
    /// Black (a fade, or the pause between credit pages).
    Black,
    Other,
}

fn classify(pixels: &[u8]) -> Frame {
    // After scaling down, thin text is grey rather than white, so "lit" means merely above black.
    let lit = pixels.iter().filter(|p| **p >= 24).count() as f64 / pixels.len().max(1) as f64;
    if lit < 0.001 {
        Frame::Black
    } else if (0.004..=0.22).contains(&lit) {
        Frame::Text
    } else {
        Frame::Other
    }
}

/// Index of the first frame of the credits, with a confidence, from per-frame classes at `FPS` frames per second.
fn credits_start(frames: &[Frame]) -> Option<(usize, f64)> {
    let n = frames.len();
    let minimum = (MIN_CREDITS_SECONDS * FPS) as usize;
    let maximum = (MAX_CREDITS_SECONDS * FPS) as usize;
    let like = |f: &Frame| *f != Frame::Other;
    for start in n.saturating_sub(maximum)..n.saturating_sub(minimum) {
        let tail = &frames[start..];
        // The credits must visibly begin inside the window: the frame before the start is an ordinary picture.
        if !like(&tail[0]) || (start > 0 && like(&frames[start - 1])) {
            continue;
        }
        let share = tail.iter().filter(|f| like(f)).count() as f64 / tail.len() as f64;
        let text = tail.iter().filter(|f| **f == Frame::Text).count() as f64 / tail.len() as f64;
        // Mostly dark to the end, and a good part of it actually has text (not just a black tail).
        if share >= TRAILING_SHARE && text >= 0.25 {
            let length = tail.len() as f64 / FPS;
            return Some((start, (share * (length / 45.0).min(1.0)).min(1.0)));
        }
    }
    None
}

async fn analyse(path: &std::path::Path, duration: f64) -> Result<Value, String> {
    let from = (duration - WINDOW_SECONDS).max(0.0);
    let mut command = Command::new(playback::binary("ffmpeg"));
    command
        .args(["-v", "error", "-nostdin", "-ss", &format!("{from:.2}"), "-i"])
        .arg(path)
        .args(["-t", &format!("{WINDOW_SECONDS}"), "-an", "-sn", "-dn", "-vf", &format!("fps={FPS},scale={WIDTH}:{HEIGHT}:flags=area,format=gray"), "-f", "rawvideo", "pipe:1"]);
    let output = crate::processes::output(&mut command, Duration::from_secs(90), 6_000_000)
        .await
        .map_err(|_| "Could not read the end of the video")?;
    if !output.status.success() {
        return Err("Could not read the end of the video".into());
    }
    let frames: Vec<Frame> = output.stdout.as_chunks::<{ WIDTH * HEIGHT }>().0.iter().map(|chunk| classify(chunk)).collect();
    // Frames cover [from, duration]; time of frame i is from + i / FPS (the window can be shorter near a short file).
    let covered = frames.len() as f64 / FPS;
    let offset = (duration - covered).max(0.0);
    Ok(match credits_start(&frames) {
        Some((index, confidence)) => json!({"start": offset + index as f64 / FPS, "confidence": confidence, "duration": duration}),
        None => json!({"start": null, "confidence": 0.0, "duration": duration}),
    })
}

pub async fn credits(State(app): State<App>, Query(query): Query<CreditsQuery>) -> Response {
    let Some(path) = playback::library_path(&app, &query.path) else {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "File is not in the library"}))).into_response();
    };
    let Ok(meta) = tokio::fs::metadata(&path).await else {
        return (StatusCode::NOT_FOUND, Json(json!({"error": "File is unavailable"}))).into_response();
    };
    let key = {
        let text = format!("{}|{}|{:?}", query.path, meta.len(), meta.modified().ok());
        let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
        format!("credits:v1:{}", digest.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>())
    };
    if let Ok(raw) = db(&app).query_row("SELECT value FROM cache WHERE key=?1", [&key], |r| r.get::<_, String>(0)) {
        if let Ok(value) = serde_json::from_str::<Value>(&raw) {
            return Json(value).into_response();
        }
    }
    let duration = match playback::probe_file(&path).await {
        Ok(info) => info["format"]["duration"].as_str().and_then(|s| s.parse::<f64>().ok()).filter(|d| d.is_finite() && *d > 0.0),
        Err(_) => None,
    };
    let Some(duration) = duration else {
        return Json(json!({"start": null, "confidence": 0.0, "duration": null})).into_response();
    };
    if duration < MIN_VIDEO_SECONDS {
        return Json(json!({"start": null, "confidence": 0.0, "duration": duration})).into_response();
    }
    let Ok(value) = analyse(&path, duration).await else {
        return Json(json!({"start": null, "confidence": 0.0, "duration": duration})).into_response();
    };
    let _ = db(&app).execute("INSERT OR REPLACE INTO cache(key,value,saved) VALUES(?1,?2,?3)", rusqlite::params![key, value.to_string(), chrono::Utc::now().timestamp()]);
    Json(value).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn picture(bright: usize, dark: bool) -> Vec<u8> {
        let mut p = vec![if dark { 8u8 } else { 120 }; WIDTH * HEIGHT];
        for pixel in p.iter_mut().take(bright) {
            *pixel = 235;
        }
        p
    }
    #[test]
    fn classifies_black_text_and_ordinary_pictures() {
        assert_eq!(classify(&picture(0, true)), Frame::Black);
        assert_eq!(classify(&picture(3, true)), Frame::Black, "a couple of lit pixels is noise");
        assert_eq!(classify(&picture(60, true)), Frame::Text);
        assert_eq!(classify(&picture(4000, true)), Frame::Other, "a big shape is a scene, not credits");
        assert_eq!(classify(&picture(0, false)), Frame::Other, "mid-grey picture");
        assert_eq!(classify(&picture(400, true)), Frame::Text);
    }
    #[test]
    fn finds_credits_that_hold_to_the_end_and_nothing_else() {
        let per = FPS as usize;
        let scene = vec![Frame::Other; 120 * per];
        let credits: Vec<Frame> = (0..70 * per).map(|i| if i % 20 < 14 { Frame::Text } else { Frame::Black }).collect();
        let frames = [scene.clone(), credits].concat();
        let (index, confidence) = credits_start(&frames).expect("credits found");
        assert_eq!(index, 120 * per, "starts where the dark text begins");
        assert!(confidence >= 0.9, "confidence {confidence}");
        // A black tail alone (a fade out) is not credits.
        let fade = [scene.clone(), vec![Frame::Black; 40 * per]].concat();
        assert!(credits_start(&fade).is_none());
        // Too short a stretch, or one that ends with a normal scene, is refused.
        let short = [scene.clone(), vec![Frame::Text; 10 * per]].concat();
        assert!(credits_start(&short).is_none());
        let interrupted = [scene.clone(), vec![Frame::Text; 40 * per], vec![Frame::Other; 15 * per]].concat();
        assert!(credits_start(&interrupted).is_none());
        // Credits that start more than three minutes before the end are not trusted.
        let early = [vec![Frame::Other; 20 * per], vec![Frame::Text; 200 * per]].concat();
        assert!(credits_start(&early).is_none());
    }
}
