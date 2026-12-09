#![forbid(unsafe_code)]

pub mod device;
mod error;
pub mod flasher;
pub mod image;
pub mod lut;
pub mod protocol;
pub mod sws;

pub use device::NebularDevice;
pub use error::{Error, Result};
pub use flasher::Flasher;
pub use image::{Canvas, DitherMode, FitMode, Framebuffer, Rotation};
pub use lut::Lut227;
pub use sws::SwsTransport;

include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
