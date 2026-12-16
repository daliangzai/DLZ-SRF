//! 候选来源：走共享内存问引擎进程，而不是把 55 万词条塞进每个正在打字的进程。
//!
//! TIP 会被记事本、浏览器、编辑器各自加载一份；词库 147 MB，进哪个进程都是白扔。
//! 引擎只管算候选，TIP 只管交互，两边靠 `srf-ipc` 的通道说话，一次往返不到 1 ms。
//!
//! 连接、自动重连、拉起引擎这些与界面无关的部分在 `srf-client` 里，
//! 粘贴板面板用的是同一份实现。这里只做两件事：把日志接到 TIP 的日志文件，
//! 以及对外保持原来的导入路径。

pub use srf_client::{EngineHandle, SourceRef, wait_for_engine};

/// 把 `srf-client` 的日志接到 TIP 的文件日志上。
///
/// 引擎拉不起来时那几行是唯一线索（「找不到 DLZ-SRF.exe」「词库路径不对」），
/// 丢了就只能看到「候选一直是空的」。
pub fn install_logger() {
    fn emit(msg: &str) {
        crate::log::log(msg);
    }
    srf_client::set_logger(emit);
}
