//! 输入法界面：候选窗、设置窗口。后续的悬浮状态栏也放这里。

pub mod candidate_window;
pub mod keys;
pub mod panel;
pub mod panel_host;
pub mod settings_window;
pub mod status_bar;

pub use candidate_window::{CandidateWindow, set_pick_handler};
pub use panel::{PastePanel, copy_to_clipboard};
pub use status_bar::{StatusBar, set_toggle_handler};
