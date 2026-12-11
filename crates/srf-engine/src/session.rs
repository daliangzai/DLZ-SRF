//! 一次输入的过程模型：按键进、候选出、上屏结束。
//!
//! 把状态机放在引擎这边而不是 TIP 里，有两个实际好处：行为可以用测试钉死（不用开
//! 记事本试），以及同一份逻辑能被命令行回放、候选窗、TIP 三处复用。
//!
//! 状态只有四个：输入串、候选列表、当前页、上次上屏的词。所有按键都归约成
//! [`Key`]，处理结果告诉调用方"该刷新候选"还是"该上屏"。

use crate::Candidate;

/// 输入法认为的一个键。TIP 负责把虚拟键码翻译成它。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// 字母、数字以外的可见字符只可能是分隔符，统一按字符传
    Char(char),
    Backspace,
    /// 空格：选第一个候选
    Space,
    /// 回车：上屏原始字母
    Enter,
    /// Esc：取消本次输入
    Escape,
    /// 数字键 1–9（0 留给"第 10 个"，暂不支持）
    Digit(u8),
    PageDown,
    PageUp,
    /// 方向键在候选里移动（暂未实现高亮，先接住按键）
    Left,
    Right,
    Up,
    Down,
}

/// 候选来源。会话只依赖这个接口，引擎本体和跨进程客户端都能接上。
///
/// 这样同一套交互逻辑（选词、翻页、退格、上屏）在命令行、候选窗、TIP 里跑的是同一份代码，
/// 测一次就够；TIP 那边换成走共享内存的实现即可。
pub trait CandidateSource {
    /// 给定输入串，返回候选。
    fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate>;

    /// 记录一次上屏。跨进程实现可以发一条异步消息，也可以先不实现。
    fn observe(&mut self, text: &str, previous: Option<&str>);
}
/// 一次按键的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// 输入串或候选变了，UI 刷新
    Updated,
    /// 上屏这些字，本次输入结束
    Commit(String),
    /// 本次输入结束但不上屏（Esc、退格删空）
    Cancelled,
    /// 这个键与输入法无关，交还给应用
    PassThrough,
}

/// 输入会话。生命周期 = 从第一个字母到上屏。
#[derive(Debug, Clone)]
pub struct Session {
    input: String,
    candidates: Vec<Candidate>,
    page: usize,
    page_size: usize,
    /// 上一次上屏的词，用于搭配学习
    last_committed: Option<String>,
    /// 已上屏但还没交给应用的文字（分页翻到一半又换词时不至于丢）——当前不用
    committed: String,
}

impl Session {
    pub fn new(page_size: usize) -> Self {
        Self {
            input: String::new(),
            candidates: Vec::new(),
            page: 0,
            page_size: page_size.clamp(1, 9),
            last_committed: None,
            committed: String::new(),
        }
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    pub fn is_active(&self) -> bool {
        !self.input.is_empty()
    }

    pub fn candidates(&self) -> &[Candidate] {
        &self.candidates
    }

    pub fn page(&self) -> usize {
        self.page
    }

    pub fn page_size(&self) -> usize {
        self.page_size
    }

    pub fn page_count(&self) -> usize {
        if self.candidates.is_empty() {
            return 1;
        }
        self.candidates.len().div_ceil(self.page_size)
    }

    /// 当前页的候选。
    pub fn page_candidates(&self) -> &[Candidate] {
        let start = (self.page * self.page_size).min(self.candidates.len());
        let end = (start + self.page_size).min(self.candidates.len());
        &self.candidates[start..end]
    }

    pub fn last_committed(&self) -> Option<&str> {
        self.last_committed.as_deref()
    }

    /// 按键入口。`source` 提供候选并接收学习记录。
    pub fn handle(&mut self, key: Key, source: &mut dyn CandidateSource) -> Outcome {
        match key {
            Key::Char(c) => self.insert_char(c, source),
            Key::Backspace => self.backspace(source),
            Key::Space => self.select_index(0, source),
            Key::Digit(n) if (1..=9).contains(&n) => {
                // 数字键必须真的选中了候选才上屏，否则它就是一个普通的数字
                let idx = (n - 1) as usize;
                if idx < self.page_candidates().len() {
                    self.select_index(idx, source)
                } else {
                    Outcome::PassThrough
                }
            }
            Key::Digit(n) => {
                // 0 = 第 10 个候选，没有就交还应用
                let idx = 9;
                if n == 0 && idx < self.page_candidates().len() {
                    self.select_index(idx, source)
                } else {
                    Outcome::PassThrough
                }
            }
            Key::Enter => {
                if self.input.is_empty() {
                    Outcome::PassThrough
                } else {
                    let raw = std::mem::take(&mut self.input);
                    self.reset();
                    Outcome::Commit(raw)
                }
            }
            Key::Escape => {
                self.reset();
                Outcome::Cancelled
            }
            Key::PageDown => {
                if self.page + 1 < self.page_count() {
                    self.page += 1;
                    Outcome::Updated
                } else {
                    Outcome::PassThrough
                }
            }
            Key::PageUp => {
                if self.page > 0 {
                    self.page -= 1;
                    Outcome::Updated
                } else {
                    Outcome::PassThrough
                }
            }
            Key::Left | Key::Right | Key::Up | Key::Down => {
                if self.is_active() {
                    Outcome::Updated
                } else {
                    Outcome::PassThrough
                }
            }
        }
    }

    /// 上屏当前页里的第 `idx` 个候选。点击候选窗时用。
    pub fn commit_candidate(&mut self, idx: usize, source: &mut dyn CandidateSource) -> Outcome {
        self.select_index(idx, source)
    }

    /// 取消本次输入（焦点切走时用），不上屏也不留候选。
    pub fn cancel(&mut self) {
        self.reset();
    }

    /// 直接上屏一段外部文字（标点、符号、快捷短语）。
    pub fn commit_text(&mut self, text: &str, source: &mut dyn CandidateSource) -> Outcome {
        self.reset();
        if text.is_empty() {
            return Outcome::Cancelled;
        }
        self.record(text, source);
        Outcome::Commit(text.to_string())
    }

    fn insert_char(&mut self, c: char, source: &mut dyn CandidateSource) -> Outcome {
        // 中文输入只吃字母和分隔符；数字、标点出现时，如果已有输入就先上屏再处理
        let accepted = c.is_ascii_alphabetic() || c == '\'';
        if !accepted {
            if self.input.is_empty() {
                return Outcome::PassThrough;
            }
            // 有输入时按空格/标点：先上屏当前首选，再把按键交还应用
            return self.select_index(0, source);
        }
        if self.input.len() >= crate::MAX_INPUT {
            return Outcome::PassThrough;
        }
        self.input.push(c.to_ascii_lowercase());
        self.refresh(source);
        Outcome::Updated
    }

    fn backspace(&mut self, source: &mut dyn CandidateSource) -> Outcome {
        if self.input.pop().is_none() {
            return Outcome::PassThrough;
        }
        if self.input.is_empty() {
            self.candidates.clear();
            self.page = 0;
            return Outcome::Cancelled;
        }
        self.refresh(source);
        Outcome::Updated
    }

    fn select_index(&mut self, idx: usize, source: &mut dyn CandidateSource) -> Outcome {
        let Some(cand) = self.page_candidates().get(idx).cloned() else {
            return if self.input.is_empty() {
                Outcome::PassThrough
            } else {
                // 有输入但没有候选：原样上屏字母，像英文那样
                let raw = std::mem::take(&mut self.input);
                self.reset();
                Outcome::Commit(raw)
            };
        };
        self.reset();
        self.record(&cand.text, source);
        Outcome::Commit(cand.text)
    }

    fn record(&mut self, text: &str, source: &mut dyn CandidateSource) {
        source.observe(text, self.last_committed.as_deref());
        self.last_committed = Some(text.to_string());
    }

    fn refresh(&mut self, source: &dyn CandidateSource) {
        self.candidates = source.candidates(&self.input, PAGE_CANDIDATE_LIMIT);
        self.page = 0;
    }

    fn reset(&mut self) {
        self.input.clear();
        self.candidates.clear();
        self.page = 0;
        self.committed.clear();
    }
}

/// 一次取多少候选。九页翻三页够用，再多也没人翻。
const PAGE_CANDIDATE_LIMIT: usize = 27;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::learning::Learning;
    use crate::lexicon::{Bigram, Lexicon};
    use crate::syllable::SyllableTable;
    use srf_config::Engine as EngineConfig;

    impl CandidateSource for Engine {
        fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
            Engine::candidates(self, input, limit)
        }

        fn observe(&mut self, text: &str, previous: Option<&str>) {
            Engine::observe(self, text, previous);
        }
    }

    fn engine() -> Engine {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("你", &["ni"], 500.0, &table);
        lex.insert("好", &["hao"], 600.0, &table);
        lex.insert("你好", &["ni", "hao"], 1200.0, &table);
        lex.insert("拟", &["ni"], 50.0, &table);
        lex.insert("泥", &["ni"], 40.0, &table);
        lex.insert("尼", &["ni"], 30.0, &table);
        lex.insert("逆", &["ni"], 20.0, &table);
        lex.insert("腻", &["ni"], 10.0, &table);
        lex.insert("匿", &["ni"], 5.0, &table);
        lex.insert("妮", &["ni"], 4.0, &table);
        lex.insert("倪", &["ni"], 3.0, &table);
        Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        )
    }

    fn type_str(s: &str, sess: &mut Session, eng: &mut Engine) -> Outcome {
        let mut last = Outcome::Updated;
        for c in s.chars() {
            last = sess.handle(Key::Char(c), eng);
        }
        last
    }

    #[test]
    fn typing_then_space_commits_best() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        assert_eq!(type_str("nihao", &mut sess, &mut eng), Outcome::Updated);
        assert_eq!(sess.input(), "nihao");
        assert_eq!(sess.candidates()[0].text, "你好");
        assert_eq!(
            sess.handle(Key::Space, &mut eng),
            Outcome::Commit("你好".into())
        );
        assert!(!sess.is_active(), "上屏后输入串要清空");
    }

    #[test]
    fn digit_selects_from_current_page() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        let second = sess.page_candidates()[1].text.clone();
        assert_eq!(
            sess.handle(Key::Digit(2), &mut eng),
            Outcome::Commit(second.clone())
        );
    }

    #[test]
    fn digit_beyond_candidates_passes_through() {
        let mut eng = engine();
        let mut sess = Session::new(3);
        type_str("ni", &mut sess, &mut eng);
        // 页大小 3，当前页只有 3 个，数字 9 不该吞掉
        let n = sess.page_candidates().len();
        assert!(n <= 3, "当前页不该超过页大小，实际 {n}");
        assert_eq!(sess.handle(Key::Digit(9), &mut eng), Outcome::PassThrough);
        assert!(sess.is_active(), "交还按键不能吃掉输入");
    }

    #[test]
    fn backspace_to_empty_cancels() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        assert_eq!(sess.handle(Key::Backspace, &mut eng), Outcome::Updated);
        assert_eq!(sess.input(), "n");
        assert_eq!(sess.handle(Key::Backspace, &mut eng), Outcome::Cancelled);
        assert!(!sess.is_active());
        assert!(sess.candidates().is_empty());
    }

    #[test]
    fn escape_cancels_without_committing() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        assert_eq!(sess.handle(Key::Escape, &mut eng), Outcome::Cancelled);
        assert!(!sess.is_active());
    }

    #[test]
    fn enter_commits_raw_letters() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        assert_eq!(
            sess.handle(Key::Enter, &mut eng),
            Outcome::Commit("nihao".into())
        );
    }

    #[test]
    fn punctuation_commits_candidate_first() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        // 空格以外的键：先把首选上屏，按键本身交还应用
        assert_eq!(
            sess.handle(Key::Char(','), &mut eng),
            Outcome::Commit("你好".into())
        );
    }

    #[test]
    fn paging_walks_candidates_and_stops_at_ends() {
        let mut eng = engine();
        let mut sess = Session::new(3);
        type_str("ni", &mut sess, &mut eng);
        assert_eq!(sess.page_count(), sess.candidates().len().div_ceil(3));
        assert_eq!(
            sess.handle(Key::PageUp, &mut eng),
            Outcome::PassThrough,
            "第一页不能再往前"
        );
        if sess.page_count() > 1 {
            assert_eq!(sess.handle(Key::PageDown, &mut eng), Outcome::Updated);
            assert_eq!(sess.page(), 1);
            assert_eq!(sess.handle(Key::PageUp, &mut eng), Outcome::Updated);
            assert_eq!(sess.page(), 0);
        }
    }

    #[test]
    fn paging_changes_what_digit_selects() {
        let mut eng = engine();
        let mut sess = Session::new(2);
        type_str("ni", &mut sess, &mut eng);
        if sess.page_count() < 2 {
            return; // 词库太小就跳过
        }
        let on_second_page = sess.candidates()[2].text.clone();
        sess.handle(Key::PageDown, &mut eng);
        assert_eq!(
            sess.handle(Key::Digit(1), &mut eng),
            Outcome::Commit(on_second_page)
        );
    }

    #[test]
    fn committed_words_are_learned() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        sess.handle(Key::Digit(2), &mut eng);
        assert!(eng.learning().word_count() > 0, "上屏的词要记进学习层");
    }

    #[test]
    fn letters_only_start_composition() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        assert_eq!(sess.handle(Key::Char(','), &mut eng), Outcome::PassThrough);
        assert_eq!(sess.handle(Key::Backspace, &mut eng), Outcome::PassThrough);
        assert_eq!(sess.handle(Key::Space, &mut eng), Outcome::PassThrough);
        assert!(!sess.is_active());
    }

    #[test]
    fn uppercase_is_folded() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("NI", &mut sess, &mut eng);
        assert_eq!(sess.input(), "ni");
    }
}
