use super::{Lang, Palette, Ui, format_bytes};
use crate::cleaner::{Contents, EntryKind, SizeEntry, read_contents};
use cpui::IconName as Icon;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use std::thread;

struct Reader {
    cancel: Arc<AtomicBool>,
    rx: mpsc::Receiver<io::Result<Contents>>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

enum Listing {
    New,
    Reading(Reader),
    Ready(Contents),
    Failed,
}

struct Page {
    path: PathBuf,
    listing: Listing,
}

pub(super) struct Detail {
    name: String,
    meta: String,
    root: PathBuf,
    allow_vcs: bool,
    pages: Vec<Page>,
    copied: bool,
}

impl Detail {
    pub(super) fn new(name: impl Into<String>, path: &Path, meta: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            meta: meta.into(),
            root: path.to_owned(),
            allow_vcs: false,
            pages: vec![Page {
                path: path.to_owned(),
                listing: Listing::New,
            }],
            copied: false,
        }
    }

    pub(super) fn with_allow_vcs(mut self, allow_vcs: bool) -> Self {
        self.allow_vcs = allow_vcs;
        self
    }

    pub(super) fn show(&mut self, ui: &mut Ui<'_>, lang: Lang, pal: Palette) {
        let back = self.pages.len() > 1;
        let page = self.pages.last_mut().expect("details always have a root");
        if matches!(page.listing, Listing::New) {
            let (tx, rx) = mpsc::channel();
            let cancel = Arc::new(AtomicBool::new(false));
            let flag = cancel.clone();
            let (root, path, allow_vcs) = (self.root.clone(), page.path.clone(), self.allow_vcs);
            let waker = ui.waker();
            thread::spawn(move || {
                let _ = tx.send(read_contents(&root, &path, allow_vcs, &flag));
                waker.wake();
            });
            page.listing = Listing::Reading(Reader { cancel, rx });
        }
        if let Listing::Reading(worker) = &page.listing {
            match worker.rx.try_recv() {
                Ok(Ok(contents)) => page.listing = Listing::Ready(contents),
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => {
                    page.listing = Listing::Failed
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let mut previous = false;
        let mut next = None;
        let mut retry = false;
        ui.dialog("result-detail")
            .title(lang.t("条目详情", "Item details"))
            .children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.text(&self.name)
                        .w_fill()
                        .truncate()
                        .tooltip(&self.name)
                        .font_semibold()
                        .text_size(17);
                    ui.text(&self.meta).w_fill().text_sm().text_color(pal.muted);
                    let mut path = page.path.to_string_lossy().into_owned();
                    ui.textarea(&mut path)
                        .read_only()
                        .multiline(2)
                        .aria_label(lang.t("完整路径", "Full path"));
                    match &page.listing {
                        Listing::Ready(Contents::Folder(entries)) => {
                            next = ui.key(&page.path, |ui| folder_rows(ui, entries, lang, pal));
                        }
                        Listing::Ready(Contents::File(bytes)) => {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.icon(Icon::File).size(16).text_color(pal.muted);
                                ui.text(lang.t("文件占用", "Size on disk")).w_fill();
                                ui.text(format_bytes(*bytes)).mono().font_semibold();
                            });
                        }
                        Listing::Failed => {
                            ui.text(lang.t(
                                "文件已变动或无法读取。",
                                "The item changed or could not be read.",
                            ))
                            .text_color(pal.ochre);
                            retry = ui
                                .button(lang.t("重新读取", "Retry"))
                                .small()
                                .outline()
                                .clicked();
                        }
                        Listing::Reading(_) | Listing::New => {
                            ui.row().gap(8).items_center().children(|ui| {
                                ui.spinner();
                                ui.text(lang.t("正在读取文件大小…", "Reading sizes…"))
                                    .text_color(pal.muted);
                            });
                        }
                    }
                    ui.row().w_fill().items_center().gap(7).children(|ui| {
                        if back {
                            previous = ui
                                .button(lang.t("上一级", "Up one level"))
                                .outline()
                                .icon(Icon::ArrowLeft)
                                .clicked();
                        }
                        ui.spacer();
                        let copy_label = if self.copied {
                            lang.t("已复制", "Copied")
                        } else {
                            lang.t("复制路径", "Copy path")
                        };
                        if ui.button(copy_label).outline().icon(Icon::Copy).clicked() {
                            ui.copy_text(page.path.to_string_lossy());
                            self.copied = true;
                        }
                        if ui.button(lang.t("完成", "Done")).primary().clicked() {
                            ui.close_dialog("result-detail");
                        }
                    });
                });
            });
        if retry || previous || next.is_some() {
            ui.request_repaint();
        }
        if retry {
            page.listing = Listing::New;
        }
        if previous {
            self.pages.pop();
            self.copied = false;
        }
        if let Some(page) = next {
            self.pages.push(page);
            self.copied = false;
        }
    }
}

fn folder_rows(ui: &mut Ui<'_>, entries: &[SizeEntry], lang: Lang, pal: Palette) -> Option<Page> {
    ui.row().w_fill().items_center().children(|ui| {
        ui.text(lang.t("目录内容", "Folder contents"))
            .font_semibold();
        ui.spacer();
        ui.text(lang.count_items(entries.len()))
            .text_sm()
            .text_color(pal.muted);
    });
    if entries.is_empty() {
        ui.text(lang.t("目录为空", "This folder is empty"))
            .text_color(pal.muted);
        return None;
    }
    let mut next = None;
    ui.column()
        .w_fill()
        .h((entries.len().min(4) * 48 + 2) as i32)
        .border(1, pal.line)
        .rounded(8)
        .overflow_hidden()
        .children(|ui| {
            ui.list(entries.len())
                .fill()
                .row_height(48)
                .show(|ui, index| {
                    let entry = &entries[index];
                    if ui.key(&entry.path, |ui| size_row(ui, entry, lang, pal)) {
                        let listing = match (entry.kind == EntryKind::File, entry.bytes) {
                            (true, Some(bytes)) => Listing::Ready(Contents::File(bytes)),
                            _ => Listing::New,
                        };
                        next = Some(Page {
                            path: entry.path.clone(),
                            listing,
                        });
                    }
                });
        });
    next
}

fn size_row(ui: &mut Ui<'_>, entry: &SizeEntry, lang: Lang, pal: Palette) -> bool {
    let name = entry.path.file_name().unwrap_or_default().to_string_lossy();
    let navigable = matches!(entry.kind, EntryKind::File | EntryKind::Folder);
    let mut open = false;
    ui.column().w_fill().children(|ui| {
        let (_, row) = ui
            .row()
            .w_fill()
            .h(47)
            .px(9)
            .gap(7)
            .items_center()
            .children_with_response(|ui| {
                ui.icon(if entry.kind == EntryKind::Folder {
                    Icon::Folder
                } else {
                    Icon::File
                })
                .size(15)
                .text_color(pal.muted);
                ui.column().w_fill().gap(2).children(|ui| {
                    ui.text(&name).w_fill().truncate().tooltip(&name).text_sm();
                    let kind = match entry.kind {
                        EntryKind::Folder => lang.count_files(entry.files),
                        EntryKind::File => lang.t("文件", "File").into(),
                        EntryKind::Link => lang.t("符号链接", "Symbolic link").into(),
                        EntryKind::Unavailable => lang.t("无法计量", "Size unavailable").into(),
                    };
                    ui.text(kind).text_size(11).text_color(pal.muted);
                });
                ui.text(entry.bytes.map(format_bytes).unwrap_or_else(|| "—".into()))
                    .mono()
                    .text_sm();
                if navigable {
                    let action = format!("{} {name}", lang.t("查看", "Inspect"));
                    open = ui
                        .button(&action)
                        .small()
                        .ghost()
                        .icon(Icon::ChevronRight)
                        .icon_only()
                        .aria_label(&action)
                        .tooltip(&action)
                        .clicked();
                }
            });
        open |= navigable && row.clicked();
        ui.separator();
    });
    open
}
