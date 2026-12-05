//! 文本对比：基于 similar 的行级 diff。

use similar::{ChangeTag, TextDiff};

#[derive(Debug, Clone, Copy, Default)]
pub struct DiffStats {
    pub same: usize,
    pub added: usize,
    pub removed: usize,
}

#[derive(Debug, Clone)]
pub struct DiffLine {
    pub tag: ChangeTag,
    pub text: String,
    pub old_no: Option<usize>,
    pub new_no: Option<usize>,
}

/// 生成逐行对比结果和统计
pub fn compare(old_text: &str, new_text: &str) -> (Vec<DiffLine>, DiffStats) {
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut lines = Vec::new();
    let mut stats = DiffStats::default();

    for change in diff.iter_all_changes() {
        let text = change.value().trim_end_matches(['\r', '\n']).to_string();
        let tag = change.tag();
        match tag {
            ChangeTag::Equal => stats.same += 1,
            ChangeTag::Delete => stats.removed += 1,
            ChangeTag::Insert => stats.added += 1,
        }
        lines.push(DiffLine {
            tag,
            text,
            old_no: change.old_index().map(|i| i + 1),
            new_no: change.new_index().map(|i| i + 1),
        });
    }
    (lines, stats)
}
