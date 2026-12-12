#![forbid(unsafe_code)]

pub mod device;
mod error;
pub mod flasher;
pub mod image;
pub mod lut;
pub mod protocol;
pub mod sws;

pub use device::{Config, NebularDevice, PanelInspection, RefreshMode, Slot, SlotLoadMode};
pub use error::{Error, Result};
pub use flasher::Flasher;
pub use image::{
    Canvas, Color, DitherMode, FitMode, FrameMirror, Framebuffer, Patch, Rect, Rotation, TextFont,
    Window,
};
pub use lut::{FrameRate, Lut227, LutBuilder, Polarity};
pub use sws::SwsTransport;

include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
