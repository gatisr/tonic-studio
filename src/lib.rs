//! tonic-studio: Supertonic 3 TTS server (`/v1/*`) + document studio (`/`, `/api/*`).
pub mod api;
pub mod audio;
pub mod config;
pub mod db;
pub mod documents;
pub mod download;
pub mod engine;
pub mod engine_spec;
pub mod engines;
pub mod merge;
pub mod mock;
pub mod scheduler;
pub mod stats;
pub mod styles;
mod synth_error;
pub mod text_rules;
pub mod ui;
pub mod voices;
pub mod whisper;

pub use tonic_text::{chunker, input, letters, numbers, preprocess};
