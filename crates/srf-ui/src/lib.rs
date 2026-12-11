//! 输入法界面。P1 只包含候选窗，后续的悬浮状态栏、皮肤、模糊合成都放这里。

pub mod candidate_window;

pub use candidate_window::{CandidateWindow, set_pick_handler};
