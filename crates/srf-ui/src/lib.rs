//! 输入法界面：候选窗、设置窗口。后续的悬浮状态栏也放这里。

pub mod candidate_window;
pub mod settings_window;

pub use candidate_window::{CandidateWindow, set_pick_handler};
