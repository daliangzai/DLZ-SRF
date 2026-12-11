//! 临时探针：用真词库验证"半截音节给前缀候选"。
//! 跑法：cargo test -p srf-engine --test real_dict_probe -- --ignored --nocapture

use srf_engine::Engine;
use srf_engine::learning::Learning;
use srf_engine::lexicon::{Bigram, Lexicon};
use srf_engine::syllable::SyllableTable;
use srf_config::Engine as EngineConfig;

#[test]
#[ignore]
fn half_typed_with_real_dict() {
    let dict = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../data/lexicon.txt");
    let table = SyllableTable::new(&[]);
    let mut lex = Lexicon::new();
    let (added, _) = lex.load_file(&dict, &table).expect("读词库");
    println!("词库 {added} 条");
    let engine = Engine::new(table, lex, Bigram::new(), Learning::new(), EngineConfig::default());
    for input in ["ni", "nih", "chongx", "nihaoq", "zhongg"] {
        let c = engine.candidates(input, 9);
        let texts: Vec<&str> = c.iter().take(4).map(|x| x.text.as_str()).collect();
        println!("{input:>8} → {} 个 {texts:?}", c.len());
    }
}
