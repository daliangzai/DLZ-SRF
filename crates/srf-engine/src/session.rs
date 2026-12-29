//! 一次输入的过程模型：按键进、候选出、上屏结束。
//!
//! 把状态机放在引擎这边而不是 TIP 里，有两个实际好处：行为可以用测试钉死（不用开
//! 记事本试），以及同一份逻辑能被命令行回放、候选窗、TIP 三处复用。
//!
//! 状态只有四个：输入串、候选列表、当前页、上次上屏的词。所有按键都归约成
//! [`Key`]，处理结果告诉调用方"该刷新候选"还是"该上屏"。

use crate::Candidate;
use crate::syllable::SyllableTable;

/// 输入法认为的一个键。TIP 负责把虚拟键码翻译成它。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// 字母、数字以外的可见字符只可能是分隔符，统一按字符传
    Char(char),
    Backspace,
    /// Delete：删插入点后面那个字符。组字中改拼音用得上——
    /// 光标挪到中间后按 Delete 删右半边，和编辑普通文本一致。
    Delete,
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
    /// 以词定字：取当前高亮候选的首字（`[`）或末字（`]`）。
    PickFirst,
    PickLast,
}

/// 候选来源。会话只依赖这个接口，引擎本体和跨进程客户端都能接上。
///
/// 这样同一套交互逻辑（选词、翻页、退格、上屏）在命令行、候选窗、TIP 里跑的是同一份代码，
/// 测一次就够；TIP 那边换成走共享内存的实现即可。
pub trait CandidateSource {
    /// 给定输入串，返回候选。
    fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate>;

    /// 只要从 `start` 起的 `count` 个候选。翻页到底时用它续拉，
    /// 不必把前面已经看过的高分词候选重算一遍。
    ///
    /// 默认实现是「取全部再切片」，只适合进程内引擎；跨进程实现会把这个偏移
    /// 直接塞进 IPC 请求，让引擎只算需要的那一段。
    fn candidates_page(&self, input: &str, start: usize, count: usize) -> Vec<Candidate> {
        self.candidates(input, start + count)
            .into_iter()
            .skip(start)
            .collect()
    }

    /// 记录一次上屏。跨进程实现发一条 `Learn` 消息给引擎。
    fn observe(&mut self, text: &str, previous: Option<&str>);

    /// 以词定字是一次明确的单字选择：给单字三次词频学习，搭配只记录一次。
    fn observe_picked_char(&mut self, text: &str, previous: Option<&str>) {
        self.observe(text, previous);
        for _ in 0..2 {
            self.observe(text, None);
        }
    }

    /// 记录一次上屏，同时带上「这串字是用哪段拼音打出来的」。
    ///
    /// 引擎靠它自造词。默认实现退回 [`observe`]：不学自造词的来源（测试用的
    /// 假源、只做词频的调用方）不用关心拼音。
    fn observe_phrase(&mut self, text: &str, pinyin: &str, previous: Option<&str>) {
        let _ = pinyin;
        self.observe(text, previous);
    }
}
/// 一次按键的结果。
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// 输入串或候选变了，UI 刷新
    Updated,
    /// 上屏这些字，本次输入结束
    Commit(String),
    /// 只上屏前缀，剩下的拼音继续组字。
    ///
    /// `text` 写进文档，`rest` 留在组字区（引擎已经按它重算过候选）。
    /// 段落候选用：三字词没进词库时靠它逐字挑。
    CommitPartial { text: String, rest: String },
    /// 退格撤销本次已选前缀：调用方先把 `text` 从文档撤回，再刷新完整拼音。
    RestorePrefix { text: String },
    /// 本次输入结束但不上屏（Esc、退格删空）
    Cancelled,
    /// 这个键与输入法无关，交还给应用
    PassThrough,
}

/// 输入会话。生命周期 = 从第一个字母到上屏。
#[derive(Debug, Clone)]
pub struct Session {
    input: String,
    /// 拼音串里的插入点（字节下标）。左右键移动它，打字插在它前面。
    ///
    /// 输入只有小写字母和分隔符，全是单字节，所以「字符下标 = 字节下标」。
    caret: usize,
    candidates: Vec<Candidate>,
    page: usize,
    page_size: usize,
    /// 分词表：左右键按它算分词落点，与组字显示的分隔符保持一致。
    table: SyllableTable,
    /// 上一次上屏的词，用于搭配学习。
    last_committed: Option<String>,
    /// 本次组字里已经逐段上屏的文字。整串上屏时把它和最后一段合起来
    /// 记成一个词组——自造词组的权重来自这里。
    committed: String,
    /// 已逐段选定文字对应的拼音，按音节边界保留各段。
    committed_pinyin: String,
    /// 逐段上屏开始前的 `last_committed`，整串学习时用它算搭配。
    phrase_prev: Option<String>,
    /// 引擎已经把候选给完了。翻到最后一页时不再重复请求。
    exhausted: bool,
    /// 本页内的高亮下标。方向键移动它，空格上屏它。
    highlight: usize,
    arrows_select_candidate: bool,
}

impl Session {
    pub fn new(page_size: usize) -> Self {
        Self {
            input: String::new(),
            caret: 0,
            candidates: Vec::new(),
            page: 0,
            page_size: page_size.clamp(1, 9),
            table: SyllableTable::new(&[]),
            last_committed: None,
            committed: String::new(),
            committed_pinyin: String::new(),
            phrase_prev: None,
            exhausted: false,
            highlight: 0,
            arrows_select_candidate: false,
        }
    }

    /// 当前高亮的候选在本页里的下标。空格上屏的就是它。
    ///
    /// 搜狗的行为：一有候选就高亮首选；按方向键移动高亮，但**只有按了方向键
    /// 才把「选中的是第几个」当回事**，没按过的时候永远上屏首选。这里用 0
    /// 作为默认值自然满足这一点。
    pub fn highlight(&self) -> usize {
        self.highlight
    }

    pub fn set_arrows_select_candidate(&mut self, enabled: bool) {
        if self.arrows_select_candidate != enabled {
            self.arrows_select_candidate = enabled;
            self.reset_highlight();
        }
    }

    pub fn arrows_select_candidate(&self) -> bool {
        self.arrows_select_candidate
    }

    /// 高亮位置清零。换页、换输入、上屏后都回到首选。
    fn reset_highlight(&mut self) {
        self.highlight = 0;
    }

    /// 改每页候选数（设置界面里改了立刻生效）。
    ///
    /// 只影响排版，不需要重查候选：已经取到的候选按新页长重新分页，
    /// 当前页号按比例收进合法范围。
    pub fn set_page_size(&mut self, page_size: usize) {
        let size = page_size.clamp(1, 9);
        if size == self.page_size {
            return;
        }
        let first = self.page * self.page_size;
        self.page_size = size;
        self.page = first / size;
    }

    /// 换用与组字显示一致的分词表（模糊音规则随配置热更新）。
    pub fn set_syllable_table(&mut self, table: SyllableTable) {
        self.table = table;
    }

    pub fn input(&self) -> &str {
        &self.input
    }

    /// 拼音串里的插入点（字节下标）。TIP 用它把系统光标放进组字区。
    pub fn caret(&self) -> usize {
        self.caret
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

    /// 已经取到的候选页数。还没拉完时是「至少还有这么多页」。
    pub fn page_count(&self) -> usize {
        if self.candidates.is_empty() {
            return 1;
        }
        self.candidates.len().div_ceil(self.page_size)
    }

    /// 后面还有没有没取到的候选。
    pub fn has_more(&self) -> bool {
        !self.exhausted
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
            Key::PickFirst => self.pick_word_char(true, source),
            Key::PickLast => self.pick_word_char(false, source),
            Key::Backspace => self.backspace(source),
            Key::Delete => self.delete_forward(source),
            Key::Space => self.select_index(self.highlight, source),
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
                    if raw.len() >= 2 && raw.bytes().all(|b| b.is_ascii_alphabetic()) {
                        self.record(&raw, source);
                    }
                    Outcome::Commit(raw)
                }
            }
            Key::Escape => {
                self.reset();
                Outcome::Cancelled
            }
            Key::PageDown => {
                let target = self.page + 1;
                self.ensure_page(target, source);
                if target * self.page_size < self.candidates.len() {
                    self.page = target;
                    self.reset_highlight();
                    Outcome::Updated
                } else {
                    Outcome::PassThrough
                }
            }
            Key::PageUp => {
                if self.page > 0 {
                    self.page -= 1;
                    self.reset_highlight();
                    Outcome::Updated
                } else {
                    Outcome::PassThrough
                }
            }
            Key::Left => {
                if !self.is_active() {
                    return Outcome::PassThrough;
                }
                if self.arrows_select_candidate {
                    self.highlight = self.highlight.saturating_sub(1);
                    return Outcome::Updated;
                }
                // 按分词移动光标：跳到严格在当前光标之前的上一个落点，也就是
                // 前一分词的末尾（`ni|hao` 按一次左键到 `ni` 末尾，再按到开头）。
                if let Some(pos) = self
                    .table
                    .cursor_stops(&self.input)
                    .into_iter()
                    .rev()
                    .find(|&p| p < self.caret)
                {
                    self.caret = pos;
                    // 候选跟着光标走：挪到新落点就重查光标左边那段
                    self.refresh(source);
                }
                // 已经在最前：吞掉，别让应用把光标移到组字外面
                Outcome::Updated
            }
            Key::Right => {
                if !self.is_active() {
                    return Outcome::PassThrough;
                }
                if self.arrows_select_candidate {
                    let last = self.page_candidates().len().saturating_sub(1);
                    if self.highlight < last {
                        self.highlight += 1;
                        return Outcome::Updated;
                    }
                    return self.handle(Key::PageDown, source);
                }
                if self.caret >= self.input.len() {
                    // 已经在末尾：往右翻页，和搜狗一样
                    self.handle(Key::PageDown, source)
                } else {
                    // 按分词移动光标：跳到严格在当前光标之后的下一个落点，
                    // 也就是当前或下一分词的末尾。
                    if let Some(pos) = self
                        .table
                        .cursor_stops(&self.input)
                        .into_iter()
                        .find(|&p| p > self.caret)
                    {
                        self.caret = pos;
                        self.refresh(source);
                    }
                    Outcome::Updated
                }
            }
            Key::Up => {
                if !self.is_active() {
                    Outcome::PassThrough
                } else if self.highlight == 0 {
                    // 已经在首个候选：什么也不做，但别把按键漏给应用——
                    // 组字中上下键移动文档光标会让人以为输入法卡住了
                    Outcome::Updated
                } else {
                    self.highlight -= 1;
                    Outcome::Updated
                }
            }
            Key::Down => {
                if !self.is_active() {
                    return Outcome::PassThrough;
                }
                let last = self.page_candidates().len().saturating_sub(1);
                if self.highlight >= last {
                    // 已经在末尾：往下翻页
                    self.handle(Key::PageDown, source)
                } else {
                    self.highlight += 1;
                    Outcome::Updated
                }
            }
        }
    }

    /// 上屏当前页里的第 `idx` 个候选。点击候选窗时用。
    pub fn commit_candidate(&mut self, idx: usize, source: &mut dyn CandidateSource) -> Outcome {
        self.select_index(idx, source)
    }

    /// 按同一串输入重新拉一遍候选（右键调权后刷新排序用）。
    pub fn requery(&mut self, source: &dyn CandidateSource) {
        if !self.input.is_empty() {
            self.refresh(source);
        }
    }

    /// 整串上屏首选：把光标挪到末尾再选第一个。
    ///
    /// 标点、回车这类「输入到此为止」的动作走这条，避免光标停在中间时
    /// 只上屏半截、标点插进剩下的拼音里。
    pub fn commit_whole(&mut self, source: &mut dyn CandidateSource) -> Outcome {
        self.caret = self.input.len();
        self.refresh(source);
        self.select_index(0, source)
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

    /// 以词定字：把当前高亮词的首字或末字单独上屏。
    ///
    /// 打 `nihao` 后按 `[` 出「你」，按 `]` 出「好」。候选只有一个字时两者等价。
    fn pick_word_char(&mut self, first: bool, source: &mut dyn CandidateSource) -> Outcome {
        if self.input.is_empty() {
            return Outcome::PassThrough;
        }
        let Some(cand) = self.page_candidates().get(self.highlight).cloned() else {
            return Outcome::Updated;
        };
        let picked = if first {
            cand.text.chars().next()
        } else {
            cand.text.chars().last()
        };
        let Some(ch) = picked else {
            return Outcome::Updated;
        };
        let text = ch.to_string();
        let previous = self.last_committed.clone();
        self.reset();
        source.observe_picked_char(&text, previous.as_deref());
        self.last_committed = Some(text.clone());
        Outcome::Commit(text)
    }

    fn insert_char(&mut self, c: char, source: &mut dyn CandidateSource) -> Outcome {
        // 中文输入只吃字母和分隔符；数字、标点出现时，如果已有输入就先上屏再处理
        let accepted = c.is_ascii_alphabetic() || c == '\'';
        if !accepted {
            if self.input.is_empty() {
                return Outcome::PassThrough;
            }
            // 有输入时按空格/标点：先上屏当前高亮，再把按键交还应用
            return self.select_index(self.highlight, source);
        }
        if self.input.len() >= crate::MAX_INPUT {
            return Outcome::PassThrough;
        }
        // 插在插入点，而不是永远追加：左右键挪过之后打字要落在那个位置
        let at = self.caret.min(self.input.len());
        self.input.insert(at, c.to_ascii_lowercase());
        self.caret = at + 1;
        self.refresh(source);
        Outcome::Updated
    }

    fn backspace(&mut self, source: &mut dyn CandidateSource) -> Outcome {
        if !self.committed.is_empty() {
            let text = std::mem::take(&mut self.committed);
            let prefix = std::mem::take(&mut self.committed_pinyin);
            let separator = if self.input.starts_with('\'') {
                ""
            } else {
                "'"
            };
            self.input = format!("{prefix}{separator}{}", self.input);
            self.caret = self.input.len();
            self.phrase_prev = None;
            self.refresh(source);
            return Outcome::RestorePrefix { text };
        }
        if self.input.is_empty() {
            return Outcome::PassThrough;
        }
        // 删插入点前面那个字符
        if self.caret > 0 {
            self.caret -= 1;
            self.input.remove(self.caret);
        }
        if self.input.is_empty() {
            self.candidates.clear();
            self.page = 0;
            return Outcome::Cancelled;
        }
        self.refresh(source);
        Outcome::Updated
    }

    /// 删插入点后面那个字符。组字中改拼音用得上：光标挪到中间后按
    /// Delete 删右半边，和编辑普通文本一致。
    ///
    /// 光标已经在末尾时吞掉按键——放给应用就会把文档里光标后那个字删掉，
    /// 而用户此刻明显是在改拼音。
    fn delete_forward(&mut self, source: &mut dyn CandidateSource) -> Outcome {
        if self.input.is_empty() {
            return Outcome::PassThrough;
        }
        if self.caret >= self.input.len() {
            return Outcome::Updated;
        }
        self.input.remove(self.caret);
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
                if raw.len() >= 2 && raw.bytes().all(|b| b.is_ascii_alphabetic()) {
                    self.record(&raw, source);
                }
                Outcome::Commit(raw)
            };
        };
        // 段落候选：只吃掉输入的前缀，剩下的继续组字
        if cand.consumed > 0
            && cand.consumed < self.input.len()
            && let Some(rest) = self.split_off_prefix(cand.consumed)
        {
            if self.committed.is_empty() {
                self.phrase_prev = self.last_committed.clone();
            }
            // 这一段吃掉的拼音是 `input[..consumed]`，自造词用它当读音
            let pinyin = self.input[..cand.consumed].to_string();
            self.committed.push_str(&cand.text);
            if !self.committed_pinyin.is_empty() {
                self.committed_pinyin.push('\'');
            }
            self.committed_pinyin.push_str(&pinyin);
            source.observe(&cand.text, self.phrase_prev.as_deref());
            self.input = rest;
            // 光标落在剩下的拼音末尾：上屏一段后立刻能看到下一段的候选
            self.caret = self.input.len();
            self.refresh(source);
            return Outcome::CommitPartial {
                text: cand.text,
                rest: self.input.clone(),
            };
        }
        if !self.committed.is_empty() {
            let phrase = format!("{}{}", std::mem::take(&mut self.committed), cand.text);
            let pinyin = format!("{}'{}", self.committed_pinyin, self.input);
            source.observe_phrase(&phrase, &pinyin, self.phrase_prev.as_deref());
            self.last_committed = Some(phrase);
            self.reset();
            return Outcome::Commit(cand.text);
        }
        // 独立上屏的候选记录文字和读音。
        let pinyin = std::mem::take(&mut self.input);
        let previous = self.last_committed.clone();
        self.reset();
        source.observe_phrase(&cand.text, &pinyin, previous.as_deref());
        self.last_committed = Some(cand.text.clone());
        Outcome::Commit(cand.text)
    }

    /// 把输入切成「前 `consumed` 字节」和「剩下的」，并去掉剩下部分开头的分隔符。
    ///
    /// 返回 `None` 表示切点不合法（不在字符边界上、剩下为空）。
    fn split_off_prefix(&self, consumed: usize) -> Option<String> {
        if consumed >= self.input.len() || !self.input.is_char_boundary(consumed) {
            return None;
        }
        let rest = self.input[consumed..].trim_start_matches('\'');
        if rest.is_empty() {
            return None;
        }
        Some(rest.to_string())
    }

    fn record(&mut self, text: &str, source: &mut dyn CandidateSource) {
        source.observe(text, self.last_committed.as_deref());
        self.last_committed = Some(text.to_string());
    }

    /// 候选查询的终点：光标左边那段拼音（去掉末尾分隔符）。
    ///
    /// 光标停在中间时候选只针对光标左边——和搜狗一致：`ni|hao` 把光标放在
    /// `ni` 后面，候选就是「你」这一批，选中它只上屏这一段，`hao` 继续组字。
    fn query_end(&self) -> usize {
        let end = self.caret.min(self.input.len());
        if end == 0 {
            return 0;
        }
        self.input[..end].trim_end_matches('\'').len()
    }

    fn refresh(&mut self, source: &dyn CandidateSource) {
        // 一次取三页：绝大多数输入在前两页就能选到，多拉一点省掉翻页时的第二次往返
        let end = self.query_end();
        self.page = 0;
        self.highlight = 0;
        if end == 0 {
            // 光标在最前面：没有可选的段落，别把整串的候选摆出来骗人
            self.candidates.clear();
            self.exhausted = true;
            return;
        }
        self.candidates = source.candidates(&self.input[..end], self.page_size * INITIAL_PAGES);
        self.exhausted = self.candidates.len() < self.page_size * INITIAL_PAGES;
    }

    /// 保证第 `target` 页（0 基）已经有候选。没有就向引擎续拉。
    ///
    /// 续拉而不是一开始就要几百个：`neihao` 这种短输入候选少，多要是浪费；
    /// `shi` 这种几百个候选的音节，多要一次就多算一遍排序。
    fn ensure_page(&mut self, target: usize, source: &mut dyn CandidateSource) {
        let need = (target + 1) * self.page_size;
        if need <= self.candidates.len() || self.exhausted {
            return;
        }
        let end = self.query_end();
        if end == 0 {
            self.exhausted = true;
            return;
        }
        let more = source.candidates_page(
            &self.input[..end],
            self.candidates.len(),
            self.page_size * 2,
        );
        if more.is_empty() {
            self.exhausted = true;
            return;
        }
        if more.len() < self.page_size * 2 {
            self.exhausted = true;
        }
        self.candidates.extend(more);
    }

    fn reset(&mut self) {
        self.input.clear();
        self.caret = 0;
        self.candidates.clear();
        self.page = 0;
        self.committed.clear();
        self.committed_pinyin.clear();
        self.phrase_prev = None;
        self.exhausted = false;
        self.highlight = 0;
    }
}

/// 一次取多少候选。九页翻三页够用，再多也没人翻。
const INITIAL_PAGES: usize = 3;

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

        fn observe_phrase(&mut self, text: &str, pinyin: &str, previous: Option<&str>) {
            Engine::observe(self, text, previous);
            Engine::learn_phrase(self, text, pinyin);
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

    #[test]
    fn typed_english_is_learned_after_three_commits_and_restored() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        for attempt in 1..=3 {
            for ch in "prefetch".chars() {
                sess.handle(Key::Char(ch), &mut eng);
            }
            assert_eq!(
                sess.handle(Key::Enter, &mut eng),
                Outcome::Commit("prefetch".into())
            );
            assert_eq!(
                eng.candidates("pref", 9)
                    .iter()
                    .any(|c| c.text == "prefetch"),
                attempt == 3,
                "英文词应在第三次上屏后进入候选"
            );
        }
        let saved = eng.learning().to_text();
        assert!(saved.contains("w\tprefetch\t3"), "{saved}");
        let mut restored = engine();
        *restored.learning_mut() = Learning::parse(&saved);
        let candidates = restored.candidates("pref", 9);
        assert!(
            candidates
                .iter()
                .any(|c| c.text == "prefetch" && c.kind == crate::CandidateKind::English),
            "{candidates:?}"
        );
    }

    fn type_str(s: &str, sess: &mut Session, eng: &mut Engine) -> Outcome {
        let mut last = Outcome::Updated;
        for c in s.chars() {
            last = sess.handle(Key::Char(c), eng);
        }
        last
    }

    /// 记下 `observe_phrase` 收到的 (字, 拼音)，用来确认 session 真把拼音传下去了。
    struct Recorder {
        engine: Engine,
        seen: Vec<(String, String)>,
    }

    impl CandidateSource for Recorder {
        fn candidates(&self, input: &str, limit: usize) -> Vec<Candidate> {
            self.engine.candidates(input, limit)
        }

        fn observe(&mut self, text: &str, previous: Option<&str>) {
            let _ = previous;
            self.seen.push((text.to_string(), String::new()));
        }

        fn observe_phrase(&mut self, text: &str, pinyin: &str, previous: Option<&str>) {
            let _ = previous;
            self.seen.push((text.to_string(), pinyin.to_string()));
        }
    }

    #[test]
    fn commit_hands_the_pinyin_to_the_engine() {
        let mut rec = Recorder {
            engine: engine(),
            seen: Vec::new(),
        };
        let mut sess = Session::new(9);
        for c in "nihao".chars() {
            sess.handle(Key::Char(c), &mut rec);
        }
        assert_eq!(
            sess.handle(Key::Space, &mut rec),
            Outcome::Commit("你好".into())
        );
        assert_eq!(
            rec.seen.last().map(|(t, p)| (t.as_str(), p.as_str())),
            Some(("你好", "nihao")),
            "上屏时要带上打这段字用的拼音: {:?}",
            rec.seen
        );
    }

    #[test]
    fn partial_selections_remember_the_whole_reading() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        // 左键按分词移动：一次就从末尾跳到 `ni` 末尾
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        let first = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "你")
            .unwrap();
        assert!(matches!(
            sess.commit_candidate(first, &mut eng),
            Outcome::CommitPartial { .. }
        ));
        let last = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "好")
            .unwrap();
        assert_eq!(
            sess.commit_candidate(last, &mut eng),
            Outcome::Commit("好".into())
        );
        assert_eq!(sess.last_committed(), Some("你好"));

        let mut rec = Recorder {
            engine: engine(),
            seen: Vec::new(),
        };
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut rec.engine);
        assert_eq!(sess.handle(Key::Left, &mut rec), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        let first = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "你")
            .unwrap();
        sess.commit_candidate(first, &mut rec);
        let last = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "好")
            .unwrap();
        sess.commit_candidate(last, &mut rec);
        assert_eq!(
            rec.seen.last().map(|(t, p)| (t.as_str(), p.as_str())),
            Some(("你好", "ni'hao"))
        );
    }

    #[test]
    fn selected_characters_form_a_reusable_phrase() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihaohao", &mut sess, &mut eng);
        // 按分词左移两次：haohao 末尾 → hao 末尾 → ni 末尾
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        let first = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "你")
            .unwrap();
        assert!(matches!(
            sess.commit_candidate(first, &mut eng),
            Outcome::CommitPartial { .. }
        ));
        // 剩下 haohao，光标在末尾；左键一次落到第一个 hao 末尾
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 3);
        let second = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "好")
            .unwrap();
        assert!(matches!(
            sess.commit_candidate(second, &mut eng),
            Outcome::CommitPartial { .. }
        ));
        let third = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "好")
            .unwrap();
        assert_eq!(
            sess.commit_candidate(third, &mut eng),
            Outcome::Commit("好".into())
        );
        assert_eq!(sess.last_committed(), Some("你好好"));
        assert!(eng.learning().has_phrase("你好好"));
        for key in ["nihaohao", "nhh", "nihaoh", "nhaohao"] {
            assert!(
                eng.candidates(key, 20).iter().any(|c| c.text == "你好好"),
                "{key}"
            );
        }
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
    fn delete_removes_the_letter_after_the_caret() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        // 左键按分词移到 `ni` 末尾，Delete 删的是右边那个音节的首字母
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        assert_eq!(sess.handle(Key::Delete, &mut eng), Outcome::Updated);
        assert_eq!(sess.input(), "niao", "应删掉光标后的 h");
        // 光标移到最前，连续 Delete 把剩下的字母删空，组字取消
        for _ in 0..2 {
            sess.handle(Key::Left, &mut eng);
        }
        assert_eq!(sess.caret(), 0);
        for _ in 0..4 {
            let _ = sess.handle(Key::Delete, &mut eng);
        }
        assert!(!sess.is_active(), "删空后应退出组字：{:?}", sess.input());
    }

    #[test]
    fn delete_at_the_end_is_swallowed() {
        // 光标在末尾时按 Delete：组字区里没东西可删，但绝不能漏给应用，
        // 否则文档里光标后面那个字会被吃掉
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        assert_eq!(sess.handle(Key::Delete, &mut eng), Outcome::Updated);
        assert_eq!(sess.input(), "ni");
        assert!(sess.is_active());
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
    fn arrows_move_highlight_and_space_commits_it() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        assert_eq!(sess.highlight(), 0);

        // 在首个候选上往上：不动，也不漏给应用
        assert_eq!(sess.handle(Key::Up, &mut eng), Outcome::Updated);
        assert_eq!(sess.highlight(), 0);

        // 往下两次，高亮落到第 3 个
        assert_eq!(sess.handle(Key::Down, &mut eng), Outcome::Updated);
        assert_eq!(sess.handle(Key::Down, &mut eng), Outcome::Updated);
        assert_eq!(sess.highlight(), 2);

        let third = sess.page_candidates()[2].text.clone();
        assert_eq!(
            sess.handle(Key::Space, &mut eng),
            Outcome::Commit(third),
            "空格上屏的必须是高亮那个"
        );
        assert_eq!(sess.highlight(), 0, "上屏后高亮回到首选");
    }

    #[test]
    fn left_right_move_the_caret_inside_pinyin() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        assert_eq!(sess.caret(), 5, "打完字插入点在末尾");

        // 左键按分词移动：末尾 → ni 末尾 → 开头，再按停在开头
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 0);
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 0);

        // 右键按分词回到末尾：开头 → ni 末尾 → 末尾
        assert_eq!(sess.handle(Key::Right, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        assert_eq!(sess.handle(Key::Right, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 5);

        // 在 ni 末尾插入一个字母，再退格删掉它
        sess.handle(Key::Left, &mut eng);
        assert_eq!(sess.caret(), 2);
        sess.handle(Key::Char('a'), &mut eng);
        assert_eq!(sess.input(), "niahao");
        assert_eq!(sess.caret(), 3);
        sess.handle(Key::Backspace, &mut eng);
        assert_eq!(sess.input(), "nihao");
        assert_eq!(sess.caret(), 2);

        // 往右回到末尾，再往右就是翻页（页数够才生效）
        for _ in 0..10 {
            if sess.caret() >= sess.input().len() {
                break;
            }
            sess.handle(Key::Right, &mut eng);
        }
        assert_eq!(sess.caret(), sess.input().len());
    }

    #[test]
    fn candidate_arrow_mode_preserves_caret_and_supports_space_and_digits() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        sess.set_arrows_select_candidate(true);
        type_str("ni", &mut sess, &mut eng);
        let caret = sess.caret();
        sess.handle(Key::Right, &mut eng);
        assert_eq!(sess.highlight(), 1);
        assert_eq!(sess.caret(), caret);
        let second = sess.page_candidates()[1].text.clone();
        assert_eq!(sess.handle(Key::Space, &mut eng), Outcome::Commit(second));
        type_str("ni", &mut sess, &mut eng);
        sess.handle(Key::Right, &mut eng);
        let first = sess.page_candidates()[0].text.clone();
        assert_eq!(sess.handle(Key::Digit(1), &mut eng), Outcome::Commit(first));
        type_str("nihao", &mut sess, &mut eng);
        sess.handle(Key::Right, &mut eng);
        sess.set_arrows_select_candidate(false);
        assert_eq!(sess.highlight(), 0);
        sess.handle(Key::Left, &mut eng);
        assert!(sess.caret() < sess.input().len());
    }

    #[test]
    fn left_right_follow_syllables_manual_separators_and_unfinished_tail() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("zhegeci", &mut sess, &mut eng);
        // 三个音节的末尾分别是 3、5、7；左键逐段跳到前一分词末尾
        for want in [5, 3, 0] {
            sess.handle(Key::Left, &mut eng);
            assert_eq!(sess.caret(), want);
        }
        sess.handle(Key::Left, &mut eng);
        assert_eq!(sess.caret(), 0, "开头再按左键不动");
        for want in [3, 5, 7] {
            sess.handle(Key::Right, &mut eng);
            assert_eq!(sess.caret(), want);
        }

        // 手打分隔符：落点在各段末尾
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("zhe'ge'ci", &mut sess, &mut eng);
        for want in [6, 3, 0] {
            sess.handle(Key::Left, &mut eng);
            assert_eq!(sess.caret(), want);
        }
        for want in [3, 6, 9] {
            sess.handle(Key::Right, &mut eng);
            assert_eq!(sess.caret(), want);
        }

        // 末尾切不开的尾巴按一段算，左键落在它前面
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("zhegec", &mut sess, &mut eng);
        for want in [5, 3, 0] {
            sess.handle(Key::Left, &mut eng);
            assert_eq!(sess.caret(), want);
        }
    }

    #[test]
    fn caret_never_leaves_the_pinyin() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        // 连按十次左键，插入点停在 0，不会漏给应用把文档光标挪走
        for _ in 0..10 {
            assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        }
        assert_eq!(sess.caret(), 0);
        // 退格在插入点 0 时不删任何东西，只刷新
        sess.handle(Key::Backspace, &mut eng);
        assert_eq!(sess.input(), "ni");
    }

    #[test]
    fn caret_decides_which_segment_gets_candidates() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        assert!(sess.candidates().iter().any(|c| c.text == "你好"));

        // 光标挪到 `ni` 后面：候选只剩这一段，选中只上屏「你」，`hao` 继续组字
        assert_eq!(sess.handle(Key::Left, &mut eng), Outcome::Updated);
        assert_eq!(sess.caret(), 2);
        let first = sess.page_candidates()[0].text.clone();
        assert!(
            sess.page_candidates().iter().all(|c| c.consumed <= 2),
            "光标前的候选不该跨过光标: {:?}",
            sess.page_candidates()
        );
        assert_eq!(
            sess.handle(Key::Space, &mut eng),
            Outcome::CommitPartial {
                text: first,
                rest: "hao".into()
            }
        );
        assert_eq!(sess.input(), "hao");
        assert_eq!(sess.caret(), 3);
    }

    #[test]
    fn composing_char_by_char_teaches_the_whole_phrase() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("这", &["zhe"], 500.0, &table);
        lex.insert("着", &["zhe"], 400.0, &table);
        lex.insert("个", &["ge"], 500.0, &table);
        lex.insert("各", &["ge"], 400.0, &table);
        lex.insert("次", &["ci"], 500.0, &table);
        let mut eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let mut sess = Session::new(9);
        type_str("zhegeci", &mut sess, &mut eng);

        for want in ["这", "个", "次"] {
            let idx = sess
                .page_candidates()
                .iter()
                .position(|c| c.text == want)
                .unwrap_or_else(|| {
                    panic!("没有单字段落候选「{want}」: {:?}", sess.page_candidates())
                });
            sess.handle(Key::Digit((idx + 1) as u8), &mut eng);
        }
        assert!(!sess.is_active(), "三段落都已上屏");

        // 整串「这个次」被记成一次词组：下次它作为一个词有额外权重
        assert!(
            eng.learning().boost("这个次") > 0.5,
            "逐段拼出来的词组没有被记住"
        );
    }

    #[test]
    fn choosing_a_prefix_commits_only_that_part() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("这", &["zhe"], 500.0, &table);
        lex.insert("个", &["ge"], 500.0, &table);
        lex.insert("次", &["ci"], 500.0, &table);
        lex.insert("这个", &["zhe", "ge"], 900.0, &table);
        let mut eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let mut sess = Session::new(9);
        type_str("zhegeci", &mut sess, &mut eng);
        // 段落候选：吃掉前两个音节的那个「这个」或者第一个字的「这」
        let idx = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "这")
            .expect("三字输入要给单字段落候选");
        assert_eq!(sess.page_candidates()[idx].consumed, 3);
        let outcome = sess.handle(Key::Digit((idx + 1) as u8), &mut eng);
        assert_eq!(
            outcome,
            Outcome::CommitPartial {
                text: "这".into(),
                rest: "geci".into()
            }
        );
        assert_eq!(sess.input(), "geci", "剩下的拼音继续组字");
        assert_eq!(sess.caret(), 4, "光标落在剩下的拼音末尾");
    }

    #[test]
    fn backspace_restores_selected_prefix_before_deleting_pinyin() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("这", &["zhe"], 500.0, &table);
        lex.insert("个", &["ge"], 500.0, &table);
        lex.insert("次", &["ci"], 500.0, &table);
        let mut eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let mut sess = Session::new(9);
        type_str("zhe'ge'ci", &mut sess, &mut eng);
        let first = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "这" && c.consumed < sess.input().len())
            .unwrap();
        assert!(matches!(
            sess.commit_candidate(first, &mut eng),
            Outcome::CommitPartial { .. }
        ));
        assert_eq!(
            sess.handle(Key::Backspace, &mut eng),
            Outcome::RestorePrefix { text: "这".into() }
        );
        assert_eq!(sess.input(), "zhe'ge'ci");
        assert!(sess.page_candidates().iter().any(|c| c.text == "这"));
        assert_eq!(sess.handle(Key::Backspace, &mut eng), Outcome::Updated);
        assert_eq!(sess.input(), "zhe'ge'c");
    }

    #[test]
    fn after_picking_a_prefix_the_rest_still_gets_candidates_and_commits_only_the_tail() {
        let table = SyllableTable::new(&[]);
        let mut lex = Lexicon::new();
        lex.insert("这", &["zhe"], 500.0, &table);
        lex.insert("个", &["ge"], 500.0, &table);
        lex.insert("次", &["ci"], 500.0, &table);
        lex.insert("这个", &["zhe", "ge"], 900.0, &table);
        let mut eng = Engine::new(
            table,
            lex,
            Bigram::new(),
            Learning::new(),
            EngineConfig::default(),
        );
        let mut sess = Session::new(9);
        type_str("zhegeci", &mut sess, &mut eng);
        let idx = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "这")
            .expect("三字输入要给单字段落候选");
        assert_eq!(
            sess.handle(Key::Digit((idx + 1) as u8), &mut eng),
            Outcome::CommitPartial {
                text: "这".into(),
                rest: "geci".into()
            }
        );
        // 剩下的拼音必须马上有一整页候选，而且首选要覆盖剩下的全部音节
        let first = sess
            .page_candidates()
            .first()
            .cloned()
            .expect("剩下的拼音要有候选");
        assert_eq!(first.consumed, 4);
        assert!(!sess.page_candidates().iter().any(|c| c.text.is_empty()));
        let second = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "个")
            .expect("剩下的拼音要给「个」这个段落候选");
        assert_eq!(
            sess.handle(Key::Digit((second + 1) as u8), &mut eng),
            Outcome::CommitPartial {
                text: "个".into(),
                rest: "ci".into()
            }
        );
        assert_eq!(sess.input(), "ci");
        let third = sess
            .page_candidates()
            .iter()
            .position(|c| c.text == "次")
            .expect("最后一段要有「次」");
        // 最后一段只上屏这一段，前面两段已经由宿主写进文档了
        assert_eq!(
            sess.handle(Key::Digit((third + 1) as u8), &mut eng),
            Outcome::Commit("次".into())
        );
        assert!(!sess.is_active());
        assert!(
            eng.learning().boost("这个次") > 0.5,
            "逐段拼完仍要整串学成词组"
        );
    }

    #[test]
    fn highlight_resets_when_input_changes() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        type_str("ni", &mut sess, &mut eng);
        sess.handle(Key::Down, &mut eng);
        sess.handle(Key::Down, &mut eng);
        assert!(sess.highlight() > 0);
        type_str("h", &mut sess, &mut eng);
        assert_eq!(sess.highlight(), 0, "换了输入串就回到首选");
    }

    #[test]
    fn right_arrow_at_page_end_turns_the_page() {
        let mut eng = engine();
        let mut sess = Session::new(2);
        type_str("ni", &mut sess, &mut eng);
        if sess.page_count() < 2 {
            return; // 词库太小就跳过
        }
        sess.handle(Key::Down, &mut eng);
        assert_eq!(sess.highlight(), 1);
        assert_eq!(sess.handle(Key::Down, &mut eng), Outcome::Updated);
        assert_eq!(sess.page(), 1, "页末再往下翻页");
        assert_eq!(sess.highlight(), 0);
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

    #[test]
    fn word_to_char_picks_first_and_last_char() {
        let mut eng = engine();
        let mut sess = Session::new(9);
        let before_first = eng.learning().boost("你");
        let before_candidate = eng
            .candidates("ni", 9)
            .iter()
            .find(|c| c.text == "你")
            .unwrap()
            .score;
        type_str("nihao", &mut sess, &mut eng);
        assert_eq!(sess.page_candidates()[0].text, "你好");
        assert_eq!(
            sess.handle(Key::PickFirst, &mut eng),
            Outcome::Commit("你".into())
        );
        assert!(eng.learning().boost("你") > before_first);
        assert_eq!(
            eng.learning().boost("你"),
            (4.0f32).ln(),
            "以词定字计三次单字学习"
        );
        let after_candidate = eng
            .candidates("ni", 9)
            .iter()
            .find(|c| c.text == "你")
            .unwrap()
            .score;
        assert!(
            after_candidate > before_candidate,
            "单字候选的排序分应随选择增加"
        );
        assert!(!sess.is_active());
        let before_last = eng.learning().boost("好");
        type_str("nihao", &mut sess, &mut eng);
        assert_eq!(
            sess.handle(Key::PickLast, &mut eng),
            Outcome::Commit("好".into())
        );
        assert!(eng.learning().boost("好") > before_last);
        assert_eq!(eng.learning().boost("好"), (4.0f32).ln());
        let saved = eng.learning().to_text();
        let restored = Learning::parse(&saved);
        assert_eq!(restored.boost("你"), eng.learning().boost("你"));
        assert_eq!(restored.boost("好"), eng.learning().boost("好"));
    }

    #[test]
    fn picked_char_respects_learning_switch() {
        let mut eng = engine();
        eng.config_mut().enable_learning = false;
        let mut sess = Session::new(9);
        type_str("nihao", &mut sess, &mut eng);
        assert_eq!(
            sess.handle(Key::PickFirst, &mut eng),
            Outcome::Commit("你".into())
        );
        assert_eq!(eng.learning().boost("你"), 0.0);
    }
}
