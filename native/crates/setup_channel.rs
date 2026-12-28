//! Private, per-launch Setup protocol. Only typed progress may cross this boundary.
//! Model IDs and order come from Setup's selection, never from a worker response.
use serde::{Deserialize, Serialize};

pub const SESSION: &str = "STORY_TTS_SESSION";
pub const CONTROL: &str = "tts.control";
pub const EVENTS: &str = "tts.events";
pub const OWNER: &str = "tts.owner";
pub const CANCEL: u8 = b'C';
pub const RETRY: u8 = b'R';
pub const LEAVE: u8 = b'L';

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Step {
    Inspect,
    Python,
    Packages,
    CudaPackages,
    CudaTest,
    Repair,
    Download(u64, u64),
    CudaDownload(u64, u64),
    BootstrapDownload(u64, u64),
    Extract,
    Verify,
    Worker,
    Ready,
    Failed,
}

impl Step {
    pub fn transfer(self) -> Option<(u64, u64)> {
        match self {
            Self::Download(done, total)
            | Self::CudaDownload(done, total)
            | Self::BootstrapDownload(done, total)
                if total > 0 =>
            {
                Some((done.min(total), total))
            }
            _ => None,
        }
    }
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Inspect => "…",
            Self::Python => "Python 3.12 · uv",
            Self::Packages => "Python · PyPI",
            Self::CudaPackages => "NVIDIA CUDA 12.8 · PyTorch 2.8",
            Self::CudaTest => "CUDA · TTS",
            Self::Repair => "Repair",
            Self::Download(done, total)
            | Self::CudaDownload(done, total)
            | Self::BootstrapDownload(done, total) => {
                return write!(
                    f,
                    "{:.1} / {:.1} MB",
                    *done as f64 / 1e6,
                    *total as f64 / 1e6
                );
            }
            Self::Extract => "TAR / MSI",
            Self::Verify => "SHA-256",
            Self::Worker => "TTS worker",
            Self::Ready => "✓",
            Self::Failed => "!",
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Issue {
    Cancelled,
    Busy,
    Space,
    Python,
    Packages,
    Digest,
    Worker,
    Other,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Event {
    Model(usize, Step),
    Paused(Issue),
}
