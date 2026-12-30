//! 有界的动态组合：姓名/称谓与拼音数值/单位，只生成候选，由用户选词上屏。
use crate::{Candidate, CandidateKind, Engine};

const TITLES: &[(&str, &str)] = &[
    ("ge", "哥"),
    ("jie", "姐"),
    ("zong", "总"),
    ("laoshi", "老师"),
    ("xiansheng", "先生"),
    ("nvshi", "女士"),
    ("shifu", "师傅"),
];
const UNITS: &[(&str, &str)] = &[
    ("gongli", "公里"),
    ("pingfangmi", "平方米"),
    ("limi", "厘米"),
    ("haomi", "毫米"),
    ("gongjin", "公斤"),
    ("qianmi", "千米"),
    ("xiaoshi", "小时"),
    ("fenzhong", "分钟"),
    ("wei", "位"),
    ("mi", "米"),
    ("ge", "个"),
    ("yuan", "元"),
    ("jin", "斤"),
    ("ke", "克"),
    ("tian", "天"),
    ("nian", "年"),
    ("sui", "岁"),
    ("ci", "次"),
    ("zhang", "张"),
    ("ben", "本"),
    ("tai", "台"),
    ("miao", "秒"),
];

impl Engine {
    pub(super) fn merge_smart_candidates(&self, input: &str, out: &mut Vec<Candidate>) {
        let mut extra = Vec::new();
        for &(suffix, title) in TITLES {
            let Some(head) = input.strip_suffix(suffix) else {
                continue;
            };
            let head = head.trim_end_matches('\'');
            if head.is_empty() || head.len() > 18 {
                continue;
            }
            let lattice = self.table.split(head);
            let mut names = self.search(head, &lattice);
            names.extend(self.index_candidates(head, !lattice.has_real_syllable, 12));
            names.extend(self.mixed_candidates(head, 12));
            names.sort_by(|a, b| b.score.total_cmp(&a.score));
            let mut seen = std::collections::HashSet::new();
            for name in names
                .into_iter()
                .filter(|c| {
                    c.consumed == head.len()
                        && (1..=3).contains(&c.text.chars().count())
                        && c.text
                            .chars()
                            .all(|ch| ('\u{3400}'..='\u{9fff}').contains(&ch))
                })
                .filter(|c| seen.insert(c.text.clone()))
                .take(8)
            {
                let text = format!("{}{title}", name.text);
                extra.push(Candidate {
                    score: name.score - 2.0 + self.learning.boost(&text),
                    text,
                    kind: CandidateKind::Phrase,
                    consumed: input.len(),
                });
            }
        }
        for &(suffix, unit) in UNITS {
            let Some(head) = input.strip_suffix(suffix) else {
                continue;
            };
            if let Some((arabic, chinese)) = number(head) {
                for text in [format!("{arabic}{unit}"), format!("{chinese}{unit}")] {
                    extra.push(Candidate {
                        score: -4.0 + self.learning.boost(&text),
                        text,
                        kind: CandidateKind::Phrase,
                        consumed: input.len(),
                    });
                }
            }
        }
        extra.sort_by(|a, b| b.score.total_cmp(&a.score));
        for candidate in extra {
            if out
                .iter()
                .any(|c| c.text == candidate.text && c.consumed == candidate.consumed)
            {
                continue;
            }
            let at = out
                .iter()
                .position(|c| c.consumed < input.len() || c.score < candidate.score)
                .unwrap_or(out.len());
            out.insert(at, candidate);
        }
    }
}

// 最长 token 优先，支持个、十、百、千、万及小数；残缺输入返回 None。
fn tokens(mut input: &str) -> Option<Vec<(u64, char)>> {
    const TOKENS: &[(&str, u64, char)] = &[
        ("liang", 2, '两'),
        ("qian", 1000, '千'),
        ("ling", 0, '零'),
        ("san", 3, '三'),
        ("liu", 6, '六'),
        ("shi", 10, '十'),
        ("bai", 100, '百'),
        ("wan", 10000, '万'),
        ("yi", 1, '一'),
        ("er", 2, '二'),
        ("si", 4, '四'),
        ("wu", 5, '五'),
        ("qi", 7, '七'),
        ("ba", 8, '八'),
        ("jiu", 9, '九'),
    ];
    let mut out = Vec::new();
    while !input.is_empty() {
        let &(pinyin, value, ch) = TOKENS.iter().find(|(s, _, _)| input.starts_with(s))?;
        out.push((value, ch));
        input = &input[pinyin.len()..];
        if out.len() > 32 {
            return None;
        }
    }
    (!out.is_empty()).then_some(out)
}

fn integer(values: &[(u64, char)]) -> Option<String> {
    if values.iter().all(|(v, _)| *v < 10) {
        return Some(
            values
                .iter()
                .map(|(v, _)| char::from(b'0' + *v as u8))
                .collect(),
        );
    }
    let mut total = 0u64;
    let mut section = 0u64;
    let mut digit = None;
    let mut last_unit = 10000;
    let mut had_wan = false;
    for &(v, _) in values {
        match v {
            0 => {
                if digit.is_some() {
                    return None;
                }
            }
            1..=9 => {
                if digit.replace(v).is_some() {
                    return None;
                }
            }
            10 | 100 | 1000 => {
                if v >= last_unit {
                    return None;
                }
                let d = match digit.take() {
                    Some(d) => d,
                    None if v == 10 && section == 0 => 1,
                    None => return None,
                };
                section += d * v;
                last_unit = v;
            }
            10000 => {
                if had_wan {
                    return None;
                }
                section += digit.take().unwrap_or(0);
                if section == 0 {
                    return None;
                }
                total = section * 10000;
                section = 0;
                last_unit = 10000;
                had_wan = true;
            }
            _ => return None,
        }
    }
    Some((total + section + digit.unwrap_or(0)).to_string())
}

fn number(input: &str) -> Option<(String, String)> {
    let compact = input.replace('\'', "");
    let (negative, input) = compact
        .strip_prefix("fu")
        .map_or((false, compact.as_str()), |s| (true, s));
    let (whole, fraction) = input
        .split_once("dian")
        .map_or((input, None), |(a, b)| (a, Some(b)));
    let values = tokens(whole)?;
    let mut arabic = integer(&values)?;
    let mut chinese: String = values.iter().map(|(_, ch)| ch).collect();
    if let Some(part) = fraction {
        let digits = tokens(part)?;
        if digits.iter().any(|(v, _)| *v >= 10) {
            return None;
        }
        arabic.push('.');
        chinese.push('点');
        for (v, ch) in digits {
            arabic.push(char::from(b'0' + v as u8));
            chinese.push(ch);
        }
    }
    if negative {
        arabic.insert(0, '-');
        chinese.insert(0, '负');
    }
    Some((arabic, chinese))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinyin_numbers() {
        for (input, arabic, chinese) in [
            ("sanbaiwushi", "350", "三百五十"),
            ("shi", "10", "十"),
            ("shier", "12", "十二"),
            ("liangqianlingwu", "2005", "两千零五"),
            ("yiwanlingliu", "10006", "一万零六"),
            ("fu'san'dian'yi'si", "-3.14", "负三点一四"),
            ("lingdianlingwu", "0.05", "零点零五"),
            ("yilingba", "108", "一零八"),
        ] {
            assert_eq!(
                number(input),
                Some((arabic.into(), chinese.into())),
                "{input}"
            );
        }
    }

    #[test]
    fn rejects_incomplete_and_invalid_numbers() {
        for input in [
            "",
            "sanb",
            "bai",
            "sanbaibai",
            "sansanshi",
            "wandian",
            "yidian",
            "yidianbai",
            "yiwanwan",
        ] {
            assert!(number(input).is_none(), "{input}");
        }
    }
}
