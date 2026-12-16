//! 引擎链路自检：装配好的安装目录能不能真的拉起引擎并拿到候选。
//!
//! 这条路径覆盖 TIP 里最容易静默失败的一段：找 `DLZ-SRF.exe`、找词库、`CreateFileMapping`
//! 重试、请求序号、候选解码。中间任何一环断了，输入法表现都是「能打拼音但没候选」。
//!
//! 没有装好（`%LOCALAPPDATA%\DLZ-SRF\data\lexicon.txt` 不存在）时测试直接跳过，
//! 这样 `cargo test` 在干净机器上仍然能过。

#![cfg(windows)]

use std::path::PathBuf;
use std::time::{Duration, Instant};

use srf_engine::session::CandidateSource;
use srf_tip::source::EngineHandle;

fn installed_dir() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("DLZ-SRF");
    let dict = dir.join("data").join("lexicon.txt");
    let exe = dir.join("bin").join("DLZ-SRF.exe");
    let legacy = dir.join("bin").join("srf.exe");
    (dict.is_file() && (exe.is_file() || legacy.is_file())).then_some(dir)
}

/// 测试用独立命名空间和短空闲退出。
///
/// 测试真的会拉起一个引擎进程。如果它用正式输入法的名字，跑完 `cargo test`
/// 之后这个调试版引擎会继续占着单实例锁，正式输入法的引擎起不来，行为看起来
/// 像「改了代码没生效」。换个名字，再让它 10 秒后自己退出。
fn isolate() {
    unsafe {
        std::env::set_var("SRF_NS", r"Local\DLZSRF.v2.test");
        std::env::set_var("SRF_IDLE_EXIT", "10");
    }
    srf_tip::source::install_logger();
}

#[test]
fn 拉起引擎并拿到候选() {
    let Some(dir) = installed_dir() else {
        eprintln!("跳过：LOCALAPPDATA 下没有装好的引擎和词库");
        return;
    };

    isolate();
    let handle = EngineHandle::new(dir);
    let started = Instant::now();
    let mut last = Vec::new();

    // 引擎第一次启动要读 55 万词条，给足 20 秒
    while started.elapsed() < Duration::from_secs(20) {
        let src = handle.source();
        last = src.candidates("nihao", 9);
        if !last.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    assert!(!last.is_empty(), "20 秒内没拿到候选，引擎链路断了");
    assert_eq!(
        last[0].text, "你好",
        "首选项应是「你好」，实际是「{}」",
        last[0].text
    );
    assert!(handle.connected(), "拿到候选后连接应处于已连状态");
}

#[test]
fn 连续请求不复用旧结果() {
    let Some(dir) = installed_dir() else {
        eprintln!("跳过：没有装好的引擎");
        return;
    };
    isolate();
    let handle = EngineHandle::new(dir);
    let src = handle.source();

    // 等引擎就绪
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        if !src.candidates("ni", 5).is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    let cases = [("nihao", "你好"), ("zhongguo", "中国"), ("women", "我们")];
    for (input, want) in cases {
        let got = src.candidates(input, 9);
        assert!(!got.is_empty(), "{input} 没有候选");
        assert_eq!(got[0].text, want, "{input} 首选错了");
    }
}

#[test]
fn 空输入不打扰引擎() {
    let Some(dir) = installed_dir() else {
        return;
    };
    isolate();
    let handle = EngineHandle::new(dir);
    let src = handle.source();
    assert!(src.candidates("", 9).is_empty());
}
