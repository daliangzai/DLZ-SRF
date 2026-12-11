// 手动查搭配分：`cargo run -p srf-data --release --example gram_query -- 中国 菜 中国 才`
//
// 参数按「前文 词」成对给；最后一个参数是文件路径时用它，否则自动找仓库里的模型。
use std::path::{Path, PathBuf};

use srf_data::gram::Grammar;

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let default = PathBuf::from("../../data/grammars/zh-hans-t-essay-bgw.gram");
    let path = if args.last().map(|a| a.ends_with(".gram")).unwrap_or(false) {
        PathBuf::from(args.pop().unwrap())
    } else {
        default
    };
    let g = match Grammar::open(Path::new(&path)) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("打不开 {}：{e}", path.display());
            std::process::exit(1);
        }
    };
    if args.is_empty() {
        eprintln!("用法：gram_query <前文> <词> [<前文> <词> ...] [模型路径]");
        return;
    }
    for pair in args.chunks(2) {
        let ctx = pair.first().cloned().unwrap_or_default();
        let word = pair.get(1).cloned().unwrap_or_default();
        let raw = g.query(&ctx, &word, false);
        println!("{ctx} + {word}\t{raw:+.4}");
    }
}
