//! The trim editor (the Mac repo's docs/recording-tools.md, part 3): a
//! recording's kept ranges, mute and speed, saved as `edits.json` next to
//! the capture and rendered to `edited.mp4` by `media_processing`.

pub mod commands;
#[cfg_attr(not(any(windows, target_os = "linux")), allow(dead_code))]
pub mod edits;
