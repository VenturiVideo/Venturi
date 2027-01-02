//! The application core without any UI: what a document session needs to
//! import, relink and export, shared by the GUI and headless hosts.

pub mod analysis;
pub mod audio_render;
pub mod export;
pub mod forced_relink;
pub mod frame_provider;
pub mod import_worker;
mod jobs;
mod media_tree;
mod project_lock;
pub mod relink_job;
pub mod repeats;
mod session;
pub mod silence;
pub mod subtitles;
pub mod transcript;
pub mod transcript_models;
#[cfg(any(test, feature = "parakeet-webgpu"))]
mod word_bounds;
pub mod word_cuts;
pub mod worker;

pub use jobs::{JobId, OtioMerged, RelinkEnd, SessionEvent, Waker, file_label};
pub use media_tree::MediaTree;
pub use project_lock::ProjectLock;
pub use session::{ChangeMark, PendingSave, Session, complete_legacy_media};
