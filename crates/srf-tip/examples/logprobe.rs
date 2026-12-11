//! 日志自检：确认日志落在哪里、写不写得进去。
//!
//! TIP 在宿主进程里跑，出问题看不到任何输出，只能靠这个文件。先验证它本身可靠。

fn main() {
    println!("LOCALAPPDATA = {:?}", std::env::var("LOCALAPPDATA"));
    println!("配置默认路径 = {:?}", srf_config::Settings::default_path());
    srf_tip::log::log("logprobe：这条应该出现在 tip.log 里");
    let log = srf_config::Settings::default_path()
        .parent()
        .map(|d| d.join("logs").join("tip.log"));
    match log {
        Some(p) => println!(
            "日志文件 {p:?} 存在={} 大小={:?}",
            p.is_file(),
            std::fs::metadata(&p).map(|m| m.len()).ok()
        ),
        None => println!("算不出日志路径"),
    }
}
