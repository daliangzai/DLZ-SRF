//! 临时探针：用真词库验证简拼、混拼、整句质量，以及索引的内存与加载开销。
//! 跑法：cargo test -p srf-engine --test real_dict_probe -- --ignored --nocapture

use srf_config::Engine as EngineConfig;
use srf_engine::Engine;
use srf_engine::learning::Learning;
use srf_engine::lexicon::{Bigram, Lexicon};
use srf_engine::syllable::SyllableTable;

#[test]
#[ignore]
fn half_typed_with_real_dict() {
    let dict = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/lexicon.txt");
    let config = EngineConfig::default();
    let table = SyllableTable::with_correction(&config.fuzzy_pairs(), &config.correction_pairs());
    let mut lex = Lexicon::new();
    let started = std::time::Instant::now();
    let (added, _) = lex.load_file(&dict, &table).expect("读词库");
    println!("词库 {added} 条，加载 {:?}", started.elapsed());
    let engine = Engine::new(
        table,
        lex,
        Bigram::new(),
        Learning::new(),
        EngineConfig::default(),
    );
    let cases = [
        ("cssssssss", "长按复现"),
        ("cssssssssssssssssssssssss", "长按复现长串"),
        ("cssssssssssssge", "无效称谓前缀"),
        ("wangge", "动态称谓"),
        ("xiaomingzong", "动态姓名称谓"),
        ("sanbaiwushiwei", "数值人数"),
        ("sandianwugongli", "小数距离"),
        ("ni", "全拼单音节"),
        ("nihao", "全拼整词"),
        ("zhongguo", "全拼三字"),
        ("zhongguoren", "全拼长词"),
        ("nh", "纯简拼"),
        ("zg", "纯简拼"),
        ("bjdx", "四段简拼"),
        ("zhg", "简拼歧义"),
        ("zhongg", "混拼末音节"),
        ("beijdx", "混拼多段"),
        ("beijingdx", "混拼三字"),
        ("jintiantianqihenhao", "整句 8 音节"),
        ("womenyiqiquchifanba", "整句 9 音节"),
        ("zhegegongnengzhenbucuo", "整句 10 音节"),
        ("woxihuannizuodecai", "整句 8 音节"),
        ("jintianwanshangchishenme", "整句 10 音节"),
        ("zheshiyigeceshi", "整句 7 音节"),
        ("nengbunengxianzaihuifu", "整句 11 音节"),
        ("zhongguorenminyinhang", "专有名词"),
        ("shanghaishifandaxue", "专有名词"),
        ("women", "常用词"),
        ("womenzai", "整句"),
        ("xianzai", "歧义切分"),
        ("nih", "半截"),
        ("nihaom", "半截末音节"),
        ("srf", "无意义"),
    ];
    for (input, label) in cases {
        let started = std::time::Instant::now();
        let c = engine.candidates(input, 9);
        let us = started.elapsed().as_micros();
        let texts: Vec<&str> = c.iter().take(5).map(|x| x.text.as_str()).collect();
        println!("{input:>24} [{label}] {} 个 {us}µs {texts:?}", c.len());
    }
}
