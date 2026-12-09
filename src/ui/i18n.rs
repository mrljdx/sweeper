#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub(super) enum Lang {
    #[default]
    ZhCn,
    En,
}

impl Lang {
    pub(super) fn cpui_locale(self) -> cpui::Locale {
        match self {
            Self::ZhCn => cpui::Locale::zh_cn(),
            Self::En => cpui::Locale::en(),
        }
    }

    pub(super) fn is_en(self) -> bool {
        matches!(self, Self::En)
    }

    pub(super) fn t<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self {
            Self::ZhCn => zh,
            Self::En => en,
        }
    }

    pub(super) fn count_items(self, count: usize) -> String {
        match self {
            Self::ZhCn => format!("{count} 项"),
            Self::En => {
                if count == 1 {
                    "1 item".into()
                } else {
                    format!("{count} items")
                }
            }
        }
    }

    pub(super) fn count_files(self, count: u64) -> String {
        match self {
            Self::ZhCn => format!("{count} 个文件"),
            Self::En => {
                if count == 1 {
                    "1 file".into()
                } else {
                    format!("{count} files")
                }
            }
        }
    }

    pub(super) fn days_ago(self, days: u64) -> String {
        match (self, days) {
            (Self::ZhCn, 0) => "今天".into(),
            (Self::ZhCn, 1) => "昨天".into(),
            (Self::ZhCn, d) => format!("{d} 天前"),
            (Self::En, 0) => "Today".into(),
            (Self::En, 1) => "Yesterday".into(),
            (Self::En, d) => format!("{d}d ago"),
        }
    }

    pub(super) fn duration_short(self, d: std::time::Duration) -> String {
        match self {
            Self::ZhCn => {
                if d.as_secs() < 1 {
                    format!("{} 毫秒", d.as_millis().max(1))
                } else {
                    format!("{:.1} 秒", d.as_secs_f64())
                }
            }
            Self::En => {
                if d.as_secs() < 1 {
                    format!("{} ms", d.as_millis().max(1))
                } else {
                    format!("{:.1} s", d.as_secs_f64())
                }
            }
        }
    }

    pub(super) fn project_lang(self, lang: crate::model::ProjectLang) -> &'static str {
        use crate::model::ProjectLang;
        match (self, lang) {
            (_, ProjectLang::KotlinKmp) => "Kotlin / KMP",
            (_, ProjectLang::Java) => "Java",
            (_, ProjectLang::Rust) => "Rust",
            (_, ProjectLang::NodeWeb) => "Node / Web",
            (_, ProjectLang::SwiftIos) => "Swift / iOS",
            (_, ProjectLang::Python) => "Python",
            (Self::ZhCn, ProjectLang::Other) => "其他",
            (Self::En, ProjectLang::Other) => "Other",
        }
    }

    pub(super) fn ai_tool(self, tool: crate::model::AiToolKind) -> &'static str {
        use crate::model::AiToolKind;
        match (self, tool) {
            (_, AiToolKind::Codex) => "Codex",
            (_, AiToolKind::Antigravity) => "Antigravity",
            (_, AiToolKind::Gemini) => "Gemini",
            (_, AiToolKind::Claude) => "Claude",
            (_, AiToolKind::Cursor) => "Cursor",
            (_, AiToolKind::Windsurf) => "Windsurf",
            (Self::ZhCn, AiToolKind::OtherAi) => "指定任务",
            (Self::En, AiToolKind::OtherAi) => "Task Output",
        }
    }
}
