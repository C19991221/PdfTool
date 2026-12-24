//! PDF 发票图片转换工具 — Rust 全量重构（egui / eframe）。
//!
//! 与原版 Python (PySide6) 版功能对齐：5 个 tab（PDF 转图片 / PDF ↔ Word/Excel /
//! 合并 PDF / 图片工具 / PDF 工具）、关键词裁剪、设置记忆（共享注册表键）、
//! 完成弹窗与日志/进度文案。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use egui::{
    Align2, Color32, CornerRadius, FontFamily, FontId, Layout, Margin, Pos2, Rect, RichText, Stroke,
    Vec2,
};

use pdftool::imageops;
use pdftool::office::OfficeKind;
use pdftool::settings::{CropRule, Settings};
use pdftool::{jobs, util};

const APP_TITLE: &str = "PDF 发票图片转换工具";
const FONT_BYTES: &[u8] = include_bytes!("../assets/NotoSansSC-Regular.ttf");
// 补充 Noto Sans SC 缺少的符号与表情字形（✔ ✅ ✘ ▸ ⚠），避免日志出现 tofu 方块。
const SYMBOL_FONT_BYTES: &[u8] = include_bytes!("../assets/NotoSansSymbols2-Regular.ttf");
const EMOJI_FONT_BYTES: &[u8] = include_bytes!("../assets/NotoEmoji-Regular.ttf");
const ICON_BYTES: &[u8] = include_bytes!("../assets/icon.png");

const BG: Color32 = Color32::from_rgb(0xF3, 0xF5, 0xF9);
const WHITE: Color32 = Color32::from_rgb(0xFF, 0xFF, 0xFF);
const PRIMARY: Color32 = Color32::from_rgb(0x25, 0x63, 0xEB);
const PRIMARY_DISABLED: Color32 = Color32::from_rgb(0x93, 0xC5, 0xFD);
const CARD_BORDER: Color32 = Color32::from_rgb(0xE5, 0xEA, 0xF2);
const TEXT: Color32 = Color32::from_rgb(0x1F, 0x29, 0x37);
const FIELD_LABEL: Color32 = Color32::from_rgb(0x4B, 0x55, 0x63);
const HINT: Color32 = Color32::from_rgb(0x9C, 0xA3, 0xAF);
const BORDER_INPUT: Color32 = Color32::from_rgb(0xD7, 0xDE, 0xE8);
const BTN_TEXT: Color32 = Color32::from_rgb(0x37, 0x41, 0x51);
const DANGER: Color32 = Color32::from_rgb(0xDC, 0x26, 0x26);
const LOG_BG: Color32 = Color32::from_rgb(0x0F, 0x17, 0x2A);
const LOG_TEXT: Color32 = Color32::from_rgb(0xD1, 0xE7, 0xFF);
const LOG_PLACEHOLDER: Color32 = Color32::from_rgb(0x64, 0x74, 0x8B);
const TAB_BG: Color32 = Color32::from_rgb(0xE5, 0xEA, 0xF2);
const TAB_TEXT: Color32 = Color32::from_rgb(0x4B, 0x55, 0x63);
const SUBTITLE: Color32 = Color32::from_rgb(0xDB, 0xEA, 0xFE);
const HEADER_END: Color32 = Color32::from_rgb(0x3B, 0x82, 0xF6);
const HEADER_LINE: Color32 = Color32::from_rgb(0x1D, 0x4E, 0xD8);
const HINT_BG: Color32 = Color32::from_rgb(0xF8, 0xFA, 0xFC);

const TABS: [&str; 5] = ["PDF 转图片", "PDF ↔ Word/Excel", "合并 PDF", "图片工具", "PDF 工具"];
const DPI_OPTIONS: [(&str, u32); 6] = [
    ("100 DPI（低清）", 100),
    ("150 DPI", 150),
    ("200 DPI（推荐）", 200),
    ("300 DPI（高清）", 300),
    ("400 DPI", 400),
    ("600 DPI（超清）", 600),
];
const OFFICE_LABELS: [&str; 4] = [
    "PDF → Word（版面还原）",
    "PDF → Excel（表格提取）",
    "Word → PDF",
    "Excel → PDF",
];
const IMAGE_MODES: [&str; 2] = ["图片批量格式转换", "图片合并为 PDF"];
const PDFTOOL_LABELS: [&str; 5] = [
    "拆分 PDF（逐页）",
    "拆分 PDF（每 N 页一组）",
    "加密 PDF（AES-256）",
    "解密 PDF",
    "PDF 转 TXT",
];

const HINT_CONVERT: &str = "① 点击“关键词设置”：添加 / 删除 / 重命名发票文件名关键字（如“增值税电子发票”）。
② 点击“范围裁切”：为每个关键字拖动红 / 绿边界线，设置专属保留范围。
③ 转换前勾选“启用关键字裁剪”：文件名含关键字的 PDF 只输出保留区域，未匹配到任何关键字的 PDF 将整页输出。";

const OFFICE_HINTS: [&str; 4] = [
    "将 PDF 转为 Word 文档：
• 文字型 PDF：按版面还原为可编辑 Word（保留段落、表格、样式）
• 扫描件（无文字层）：自动启用 OCR 识别，也可手动勾选右侧 OCR 选项",
    "将 PDF 转为 Excel 表格：
• 自动识别页面中的表格区域，还原为单元格数据
• 表格外的文字按行输出，每页一个工作表
• 扫描件（无文字层）：自动启用 OCR 识别，也可手动勾选右侧 OCR 选项",
    "将 Word 文档转为 PDF：
• 调用本机 Microsoft Office Word 导出，版式与 Word 中完全一致
• 支持 .docx / .doc 文件，批量转换",
    "将 Excel 工作簿转为 PDF：
• 调用本机 Microsoft Office Excel 导出
• 支持 .xlsx / .xls 文件，多工作表一并导出",
];

const IMAGE_HINTS: [&str; 2] = [
    "图片批量格式转换：
• 输入文件夹中的所有图片（PNG/JPG/WebP/BMP/TIFF/GIF）统一转换为目标格式
• 输出到输出文件夹，与原文件同名、仅改扩展名
• 透明 PNG 转 JPG/BMP 时自动铺白底，动图取第一帧",
    "图片合并为 PDF：
• 输入文件夹中的所有图片按文件名自然顺序合并为一个 PDF
• 每张图片一页，自动适配页面大小，输出到输出文件夹",
];

const PDFTOOL_HINTS: [&str; 5] = [
    "拆分 PDF（逐页）：
• 输入文件夹中的每个 PDF 按页拆分为独立文件
• 输出命名：xxx_第001页.pdf",
    "拆分 PDF（每 N 页一组）：
• 输入文件夹中的每个 PDF 按指定页数分组拆分
• 输出命名：xxx_第001-003页.pdf",
    "加密 PDF：
• 用密码保护 PDF（AES-256），打开需要输入密码
• 请务必记住密码，忘记后无法找回
• 输出命名：xxx_加密.pdf",
    "解密 PDF：
• 输入原密码去除 PDF 的打开密码保护
• 输出命名：xxx_解密.pdf",
    "PDF 转 TXT：
• 提取 PDF 的文字层内容为 UTF-8 文本文件
• 扫描件（无文字层）提取结果为空，请改用 PDF↔Word/Excel 的 OCR 功能",
];

const HINT_MERGE: &str = "将输入文件夹中的所有 PDF 按文件名顺序合并为一个 PDF 文件：
• 支持数字自然排序（发票1、发票2、发票10 会按正确顺序合并）
• 输出到输出文件夹，文件名自动带时间戳，如：合并_20260810_153000.pdf";

fn main() -> eframe::Result {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1120.0, 840.0])
        .with_min_inner_size([980.0, 720.0])
        .with_title(APP_TITLE);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(ICON_BYTES) {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native(
        APP_TITLE,
        options,
        Box::new(|cc| {
            configure_fonts(&cc.egui_ctx);
            configure_style(&cc.egui_ctx);
            Ok(Box::new(App::new()))
        }),
    )
}

fn configure_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "noto-sans-sc".to_owned(),
        Arc::new(egui::FontData::from_static(FONT_BYTES)),
    );
    fonts.font_data.insert(
        "noto-symbols".to_owned(),
        Arc::new(egui::FontData::from_static(SYMBOL_FONT_BYTES)),
    );
    fonts.font_data.insert(
        "noto-emoji".to_owned(),
        Arc::new(egui::FontData::from_static(EMOJI_FONT_BYTES).tweak(egui::FontTweak {
            scale: 0.81,
            ..Default::default()
        })),
    );
    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .splice(0..0, ["noto-sans-sc".into(), "noto-symbols".into(), "noto-emoji".into()]);
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .extend(["noto-sans-sc".into(), "noto-symbols".into(), "noto-emoji".into()]);
    ctx.set_fonts(fonts);
}

fn configure_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.all_styles_mut(|style| {
        style.visuals = egui::Visuals::light();
        style.visuals.panel_fill = BG;
        style.visuals.window_fill = WHITE;
        style.visuals.extreme_bg_color = WHITE;
        style.visuals.override_text_color = Some(TEXT);
        style.visuals.widgets.inactive.bg_fill = WHITE;
        style.visuals.widgets.inactive.weak_bg_fill = WHITE;
        style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, BORDER_INPUT);
        style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, PRIMARY);
        style.visuals.widgets.active.bg_stroke = Stroke::new(1.0, PRIMARY);
        style.spacing.item_spacing = Vec2::new(8.0, 8.0);
        style.spacing.button_padding = Vec2::new(10.0, 4.0);
        style.spacing.window_margin = Margin::same(12);
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::new(13.5, FontFamily::Proportional));
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::new(13.5, FontFamily::Proportional));
        style
            .text_styles
            .insert(egui::TextStyle::Small, FontId::new(11.5, FontFamily::Proportional));
    });
}

// ───────────────────────────── 小部件 ─────────────────────────────

fn field_label(text: &str) -> RichText {
    RichText::new(text).size(13.0).color(FIELD_LABEL)
}

fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool, width: f32, height: f32) -> egui::Response {
    let btn = egui::Button::new(
        RichText::new(text)
            .size(14.0)
            .strong()
            .color(if enabled { WHITE } else { Color32::from_rgb(0xE8, 0xF1, 0xFF) }),
    )
    .fill(if enabled { PRIMARY } else { PRIMARY_DISABLED })
    .stroke(Stroke::NONE)
    .corner_radius(CornerRadius::same(8))
    .min_size(Vec2::new(width, height));
    ui.add_enabled(enabled, btn)
}

fn secondary_button(ui: &mut egui::Ui, text: &str, width: f32) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).size(13.0).color(BTN_TEXT))
        .fill(WHITE)
        .stroke(Stroke::new(1.0, BORDER_INPUT))
        .corner_radius(CornerRadius::same(7))
        .min_size(Vec2::new(width, 30.0));
    ui.add(btn)
}

fn danger_button(ui: &mut egui::Ui, text: &str, width: f32) -> egui::Response {
    let btn = egui::Button::new(RichText::new(text).size(13.0).color(DANGER))
        .fill(WHITE)
        .stroke(Stroke::new(1.0, BORDER_INPUT))
        .corner_radius(CornerRadius::same(7))
        .min_size(Vec2::new(width, 30.0));
    ui.add(btn)
}

fn hint_card(ui: &mut egui::Ui, title: &str, body: &str) {
    egui::Frame::new()
        .fill(HINT_BG)
        .stroke(Stroke::new(1.0, CARD_BORDER))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(13.5).strong().color(PRIMARY));
            ui.add_space(2.0);
            ui.label(RichText::new(body).size(12.5).color(FIELD_LABEL));
        });
}

fn open_dir(path: &Path) {
    let _ = std::process::Command::new("explorer").arg(path).spawn();
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| PathBuf::from("."))
}

// ───────────────────────────── 状态 ─────────────────────────────

#[derive(Clone)]
enum JobMode {
    Convert { out: PathBuf },
    Office { out: PathBuf },
    Merge { out_path: PathBuf },
    ImageMerge { out_path: PathBuf },
    ImageConvert { out: PathBuf },
    PdfTool { out: PathBuf },
}

impl JobMode {
    fn out_dir(&self) -> PathBuf {
        match self {
            JobMode::Convert { out }
            | JobMode::Office { out }
            | JobMode::ImageConvert { out }
            | JobMode::PdfTool { out } => out.clone(),
            JobMode::Merge { out_path } | JobMode::ImageMerge { out_path } => out_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_default(),
        }
    }
}

enum WorkerMsg {
    Event(jobs::Event),
    Done(Result<jobs::DoneKind, String>),
}

struct WorkerHandle {
    rx: Receiver<WorkerMsg>,
    cancel: Arc<AtomicBool>,
    mode: JobMode,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MsgKind {
    Info,
    Warn,
    Critical,
}

struct MessageBox {
    title: String,
    body: String,
    kind: MsgKind,
    confirm_delete: Option<usize>,
    open_after: Option<PathBuf>,
}

#[derive(Clone)]
enum PromptAction {
    AddKeyword,
    RenameKeyword(usize),
}

struct PromptState {
    title: String,
    hint: String,
    text: String,
    action: PromptAction,
    error: Option<String>,
    first_frame: bool,
}

struct App {
    settings: Settings,
    tab: usize,
    input: String,
    output: String,
    dpi_idx: usize,
    crop_enabled: bool,
    rules: Vec<CropRule>,
    office_idx: usize,
    ocr_enabled: bool,
    image_mode: usize,
    image_fmt: usize,
    pdftool_idx: usize,
    split_group: i32,
    pdf_pwd: String,
    running: bool,
    active_tab: usize,
    progress: f32,
    status: String,
    logs: Vec<String>,
    worker: Option<WorkerHandle>,
    kw_open: bool,
    kw_selected: Option<usize>,
    crop_open: bool,
    crop_sel: usize,
    crop_drag: Option<u8>,
    crop_dirty: bool,
    prompt: Option<PromptState>,
    message: VecDeque<MessageBox>,
}

impl App {
    fn new() -> Self {
        let mut app = App {
            settings: Settings::new(),
            tab: 0,
            input: String::new(),
            output: String::new(),
            dpi_idx: 2,
            crop_enabled: false,
            rules: Vec::new(),
            office_idx: 0,
            ocr_enabled: false,
            image_mode: 0,
            image_fmt: 0,
            pdftool_idx: 0,
            split_group: 5,
            pdf_pwd: String::new(),
            running: false,
            active_tab: 0,
            progress: 0.0,
            status: "就绪".to_string(),
            logs: Vec::new(),
            worker: None,
            kw_open: false,
            kw_selected: None,
            crop_open: false,
            crop_sel: 0,
            crop_drag: None,
            crop_dirty: false,
            prompt: None,
            message: VecDeque::new(),
        };
        app.load_settings();
        app
    }

    fn load_settings(&mut self) {
        self.input = self.settings.get_str("input_dir", "");
        self.output = self.settings.get_str("output_dir", "");
        let dpi = self.settings.get_int("dpi", 200);
        self.dpi_idx = DPI_OPTIONS
            .iter()
            .position(|(_, d)| *d as i64 == dpi)
            .unwrap_or(2);
        self.crop_enabled = self.settings.get_bool("crop_enabled", false);
        self.rules = self.settings.load_rules();
        self.office_idx = self.settings.get_int("office_type", 0).clamp(0, 3) as usize;
        self.ocr_enabled = self.settings.get_bool("ocr_enabled", false);
        self.tab = self.settings.get_int("last_tab", 0).clamp(0, 4) as usize;
        self.image_mode = self.settings.get_int("img_mode", 0).clamp(0, 1) as usize;
        self.image_fmt = self.settings.get_int("img_fmt", 0).clamp(0, 5) as usize;
        self.pdftool_idx = self.settings.get_int("pdftool_type", 0).clamp(0, 4) as usize;
        self.split_group = self.settings.get_int("split_group", 5).clamp(2, 100) as i32;
        self.pdf_pwd = self.settings.get_str("pdf_pwd", "");
    }

    fn save_rules(&mut self) {
        self.settings.save_rules(&self.rules);
    }

    fn push_log(&mut self, text: &str) {
        self.logs.push(format!("[{}] {}", util::now_hms(), text));
    }

    fn push_box(
        &mut self,
        title: &str,
        body: String,
        kind: MsgKind,
        confirm_delete: Option<usize>,
        open_after: Option<PathBuf>,
    ) {
        self.message.push_back(MessageBox {
            title: title.to_string(),
            body,
            kind,
            confirm_delete,
            open_after,
        });
    }

    fn warn(&mut self, body: &str) {
        self.push_box("提示", body.to_string(), MsgKind::Warn, None, None);
    }

    fn critical(&mut self, title: &str, body: &str) {
        self.push_box(title, body.to_string(), MsgKind::Critical, None, None);
    }

    fn set_busy(&mut self, busy: bool) {
        self.running = busy;
        if busy {
            self.active_tab = self.tab;
            self.progress = 0.0;
            self.status = "正在准备…".to_string();
            self.logs.clear();
        }
    }

    fn request_cancel(&mut self) {
        if let Some(w) = &self.worker {
            w.cancel.store(true, Ordering::SeqCst);
            self.status = "正在取消…".to_string();
        }
    }

    fn check_dirs(&mut self) -> Option<PathBuf> {
        let in_dir = self.input.trim().to_string();
        if in_dir.is_empty() || !Path::new(&in_dir).is_dir() {
            self.warn("请先选择有效的输入文件夹（存放待处理文件的目录）");
            return None;
        }
        let out = self.output.trim().to_string();
        if out.is_empty() {
            self.warn("请先选择输出文件夹");
            return None;
        }
        if let Err(e) = std::fs::create_dir_all(&out) {
            self.warn(&format!("无法创建输出文件夹：{e}"));
            return None;
        }
        Some(PathBuf::from(out))
    }

    fn browse_input(&mut self) {
        let cur = self.input.trim().to_string();
        let start = if !cur.is_empty() && Path::new(&cur).is_dir() {
            PathBuf::from(cur)
        } else {
            home_dir()
        };
        if let Some(d) = rfd::FileDialog::new()
            .set_title("选择 PDF 存放文件夹")
            .set_directory(&start)
            .pick_folder()
        {
            let s = d.to_string_lossy().into_owned();
            self.input = s.clone();
            self.settings.set("input_dir", &s);
            self.push_log(&format!("输入文件夹：{s}"));
        }
    }

    fn browse_output(&mut self) {
        let cur = self.output.trim().to_string();
        let start = if !cur.is_empty() && Path::new(&cur).is_dir() {
            PathBuf::from(cur)
        } else {
            home_dir()
        };
        if let Some(d) = rfd::FileDialog::new()
            .set_title("选择输出文件夹")
            .set_directory(&start)
            .pick_folder()
        {
            let s = d.to_string_lossy().into_owned();
            self.output = s.clone();
            self.settings.set("output_dir", &s);
            self.push_log(&format!("输出文件夹：{s}"));
        }
    }

    // ───────────────────────── 后台任务 ─────────────────────────

    fn launch(
        &mut self,
        mode: JobMode,
        job: Box<dyn FnOnce(Arc<AtomicBool>, &mut dyn FnMut(jobs::Event)) -> Result<jobs::DoneKind, String> + Send>,
    ) {
        let (tx, rx) = std::sync::mpsc::channel::<WorkerMsg>();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel2 = cancel.clone();
        std::thread::spawn(move || {
            let tx2 = tx.clone();
            let mut emit = |e: jobs::Event| {
                let _ = tx2.send(WorkerMsg::Event(e));
            };
            let res = job(cancel2, &mut emit);
            let _ = tx.send(WorkerMsg::Done(res));
        });
        self.worker = Some(WorkerHandle { rx, cancel, mode });
    }

    fn poll_worker(&mut self, ctx: &egui::Context) {
        let mut events: Vec<jobs::Event> = Vec::new();
        let mut done: Option<Result<jobs::DoneKind, String>> = None;
        if let Some(w) = &self.worker {
            loop {
                match w.rx.try_recv() {
                    Ok(WorkerMsg::Event(e)) => events.push(e),
                    Ok(WorkerMsg::Done(r)) => {
                        done = Some(r);
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        done = Some(Err("后台任务异常退出".to_string()));
                        break;
                    }
                }
            }
        }
        for e in events {
            match e {
                jobs::Event::Log(s) => self.push_log(&s),
                jobs::Event::Progress(p, s) => {
                    self.progress = (p as f32 / 100.0).clamp(0.0, 1.0);
                    self.status = s;
                }
            }
        }
        if let Some(res) = done {
            let mode = self.worker.take().map(|w| w.mode);
            self.running = false;
            self.handle_done(res, mode);
        }
        if self.worker.is_some() {
            ctx.request_repaint_after(Duration::from_millis(50));
        }
    }

    fn handle_done(&mut self, res: Result<jobs::DoneKind, String>, mode: Option<JobMode>) {
        match res {
            Err(e) => {
                self.status = "处理失败".to_string();
                self.push_box("处理失败", e, MsgKind::Critical, None, None);
            }
            Ok(kind) => {
                let out = mode.as_ref().map(|m| m.out_dir()).unwrap_or_default();
                match kind {
                    jobs::DoneKind::Convert { ok, images } => {
                        self.progress = 1.0;
                        self.status = format!("完成：{ok} 个文件，共 {images} 张图片");
                        self.push_box(
                            "转换完成",
                            format!("转换完成！\n成功：{ok} 个文件，共 {images} 张图片\n输出目录：{}", out.display()),
                            MsgKind::Info,
                            None,
                            Some(out),
                        );
                    }
                    jobs::DoneKind::Office { ok, mode } => {
                        self.progress = 1.0;
                        self.status = format!("完成：{ok} 个文件");
                        self.push_box(
                            "转换完成",
                            format!("转换完成！\n成功：{ok} 个文件（{mode}）\n输出目录：{}", out.display()),
                            MsgKind::Info,
                            None,
                            Some(out),
                        );
                    }
                    jobs::DoneKind::Merge { pages, out_path } => {
                        self.progress = 1.0;
                        self.status = format!("合并完成：共 {pages} 页");
                        let open = Path::new(&out_path)
                            .parent()
                            .map(|p| p.to_path_buf())
                            .unwrap_or_else(|| out.clone());
                        self.push_box(
                            "合并完成",
                            format!("合并完成！共 {pages} 页\n输出文件：{out_path}"),
                            MsgKind::Info,
                            None,
                            Some(open),
                        );
                    }
                    jobs::DoneKind::Image { ok, info } => {
                        self.progress = 1.0;
                        self.status = format!("完成：{ok} 个文件（{info}）");
                        self.push_box(
                            "处理完成",
                            format!("处理完成！\n成功：{ok} 个文件（{info}）\n输出目录：{}", out.display()),
                            MsgKind::Info,
                            None,
                            Some(out),
                        );
                    }
                    jobs::DoneKind::ImageMerge { pages, out_path } => {
                        self.progress = 1.0;
                        self.status = format!("完成：{pages} 个文件（{out_path}）");
                        self.push_box(
                            "处理完成",
                            format!("处理完成！\n成功：{pages} 个文件（{out_path}）\n输出目录：{}", out.display()),
                            MsgKind::Info,
                            None,
                            Some(out),
                        );
                    }
                    jobs::DoneKind::PdfTool { ok } => {
                        self.progress = 1.0;
                        self.status = format!("完成：{ok} 个文件");
                        self.push_box(
                            "处理完成",
                            format!("处理完成！\n成功：{ok} 个文件\n输出目录：{}", out.display()),
                            MsgKind::Info,
                            None,
                            Some(out),
                        );
                    }
                }
            }
        }
    }

    // ───────────────────────── 开始任务 ─────────────────────────

    fn start_convert(&mut self) {
        if self.running {
            return;
        }
        let Some(out) = self.check_dirs() else { return };
        let pdfs = util::find_files(Path::new(self.input.trim()), &[".pdf"]);
        if pdfs.is_empty() {
            self.warn("输入文件夹中没有找到 PDF 文件");
            return;
        }
        let dpi = DPI_OPTIONS[self.dpi_idx].1;
        let rules = self.rules.clone();
        self.set_busy(true);
        self.push_log(&format!(
            "开始转换：{} 个 PDF，清晰度 {} DPI，输出目录：{}",
            pdfs.len(),
            dpi,
            out.display()
        ));
        if self.crop_enabled && !self.rules.is_empty() {
            self.push_log(&format!("已启用裁剪规则：{} 条", self.rules.len()));
        }
        let out2 = out.clone();
        self.launch(
            JobMode::Convert { out },
            Box::new(move |cancel, emit| {
                jobs::run_convert(&pdfs, &out2, dpi, &rules, cancel.as_ref(), emit)
            }),
        );
    }

    fn start_office(&mut self) {
        if self.running {
            return;
        }
        let Some(out) = self.check_dirs() else { return };
        let kind = OfficeKind::from_index(self.office_idx);
        let files = if kind.is_pdf_out() {
            let f = util::find_files(Path::new(self.input.trim()), &[".pdf"]);
            if f.is_empty() {
                self.warn("输入文件夹中没有找到 PDF 文件");
                return;
            }
            f
        } else if self.office_idx == 2 {
            let f = util::find_files(Path::new(self.input.trim()), &[".docx", ".doc"]);
            if f.is_empty() {
                self.warn("输入文件夹中没有找到 Word 文件（.docx/.doc）");
                return;
            }
            f
        } else {
            let f = util::find_files(Path::new(self.input.trim()), &[".xlsx", ".xls"]);
            if f.is_empty() {
                self.warn("输入文件夹中没有找到 Excel 文件（.xlsx/.xls）");
                return;
            }
            f
        };
        if !jobs::office_backend_available() {
            self.critical(
                "提示",
                "未找到 Office 转换后端，无法进行 PDF ↔ Word/Excel 转换。\n请确认 backend/office_backend 已随程序安装。",
            );
            return;
        }
        let use_ocr = self.ocr_enabled;
        self.set_busy(true);
        self.push_log(&format!(
            "开始转换：{} 个文件，类型：{}",
            files.len(),
            OFFICE_LABELS[self.office_idx]
        ));
        let out2 = out.clone();
        self.launch(
            JobMode::Office { out },
            Box::new(move |cancel, emit| {
                jobs::run_office(&files, &out2, kind, use_ocr, cancel.as_ref(), emit)
            }),
        );
    }

    fn start_merge(&mut self) {
        if self.running {
            return;
        }
        let Some(out) = self.check_dirs() else { return };
        let pdfs = util::find_files(Path::new(self.input.trim()), &[".pdf"]);
        if pdfs.is_empty() {
            self.warn("输入文件夹中没有找到 PDF 文件");
            return;
        }
        if pdfs.len() < 2 {
            self.warn("至少需要 2 个 PDF 文件才能合并");
            return;
        }
        let out_path = out.join(format!("合并_{}.pdf", util::now_compact()));
        self.set_busy(true);
        self.push_log(&format!(
            "开始合并 {} 个文件 → {}",
            pdfs.len(),
            out_path.display()
        ));
        let op = out_path.clone();
        self.launch(
            JobMode::Merge { out_path },
            Box::new(move |_cancel, emit| jobs::run_merge(&pdfs, &op, emit)),
        );
    }

    fn start_image(&mut self) {
        if self.running {
            return;
        }
        let Some(out) = self.check_dirs() else { return };
        let images = imageops::find_images(Path::new(self.input.trim()));
        if images.is_empty() {
            self.warn("输入文件夹中没有找到图片文件");
            return;
        }
        let fmt = imageops::OUT_FORMATS[self.image_fmt].to_string();
        if self.image_mode == 1 {
            let out_path = out.join(format!("图片合并_{}.pdf", util::now_compact()));
            self.set_busy(true);
            self.push_log(&format!("开始处理：{} 张图片，操作：图片合并为 PDF", images.len()));
            let op = out_path.clone();
            self.launch(
                JobMode::ImageMerge { out_path },
                Box::new(move |cancel, emit| jobs::run_image_merge(&images, &op, cancel.as_ref(), emit)),
            );
        } else {
            self.set_busy(true);
            self.push_log(&format!(
                "开始处理：{} 张图片，操作：图片批量格式转换 → {}",
                images.len(),
                fmt
            ));
            let out2 = out.clone();
            let fmt2 = fmt.clone();
            self.launch(
                JobMode::ImageConvert { out },
                Box::new(move |cancel, emit| {
                    jobs::run_image_convert(&images, &out2, &fmt2, cancel.as_ref(), emit)
                }),
            );
        }
    }

    fn start_pdftool(&mut self) {
        if self.running {
            return;
        }
        let Some(out) = self.check_dirs() else { return };
        let pdfs = util::find_files(Path::new(self.input.trim()), &[".pdf"]);
        if pdfs.is_empty() {
            self.warn("输入文件夹中没有找到 PDF 文件");
            return;
        }
        let key = self.pdftool_idx;
        let pwd = self.pdf_pwd.trim().to_string();
        if (key == 2 || key == 3) && pwd.is_empty() {
            self.warn("请先输入密码");
            return;
        }
        let group = if key == 1 { self.split_group.clamp(2, 100) as usize } else { 1 };
        let opname = match key {
            0 | 1 => "拆分 PDF",
            2 => "加密 PDF",
            3 => "解密 PDF",
            _ => "PDF 转 TXT",
        };
        self.settings.set("pdf_pwd", &pwd);
        self.settings.set("split_group", &self.split_group.to_string());
        self.set_busy(true);
        self.push_log(&format!("开始处理：{} 个 PDF，操作：{}", pdfs.len(), opname));
        let out2 = out.clone();
        self.launch(
            JobMode::PdfTool { out },
            Box::new(move |cancel, emit| {
                jobs::run_pdftool(&pdfs, &out2, key, &pwd, group, cancel.as_ref(), emit)
            }),
        );
    }

    // ───────────────────────── 弹窗状态处理 ─────────────────────────

    fn delete_rule(&mut self, i: usize) {
        if i >= self.rules.len() {
            return;
        }
        let name = self.rules[i].keyword.clone();
        self.rules.remove(i);
        let n = self.rules.len();
        if n == 0 {
            self.kw_selected = None;
            self.crop_sel = 0;
        } else {
            if let Some(s) = self.kw_selected {
                self.kw_selected = Some(s.min(n - 1));
            }
            if self.crop_sel >= n {
                self.crop_sel = n - 1;
            }
        }
        self.save_rules();
        self.push_log(&format!("已删除关键字：{name}"));
    }

    fn submit_prompt(&mut self) {
        let Some(p) = self.prompt.as_ref() else { return };
        let name = p.text.trim().to_string();
        let action = p.action.clone();
        if name.is_empty() {
            self.prompt = None;
            return;
        }
        match action {
            PromptAction::AddKeyword => {
                if self.rules.iter().any(|r| r.keyword == name) {
                    if let Some(p) = self.prompt.as_mut() {
                        p.error = Some(format!("关键字“{name}”已存在"));
                    }
                    return;
                }
                self.rules.push(CropRule { keyword: name.clone(), top: 0, bottom: 100 });
                self.save_rules();
                self.push_log(&format!("已添加关键字：{name}（默认整页输出）"));
                self.prompt = None;
            }
            PromptAction::RenameKeyword(i) => {
                if i >= self.rules.len() {
                    self.prompt = None;
                    return;
                }
                let old = self.rules[i].keyword.clone();
                if old == name {
                    self.prompt = None;
                    return;
                }
                if self.rules.iter().enumerate().any(|(j, r)| j != i && r.keyword == name) {
                    if let Some(p) = self.prompt.as_mut() {
                        p.error = Some(format!("关键字“{name}”已存在"));
                    }
                    return;
                }
                self.rules[i].keyword = name.clone();
                self.save_rules();
                self.push_log(&format!("关键字已重命名：{old} → {name}"));
                self.prompt = None;
            }
        }
    }

    // ───────────────────────── 界面绘制 ─────────────────────────

    fn header(&mut self, ui: &mut egui::Ui) {
        let w = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 64.0), egui::Sense::hover());
        let p = ui.painter_at(rect);
        p.add(egui::Shape::gradient_rect(
            rect,
            egui::Direction::LeftToRight,
            [PRIMARY, HEADER_END],
        ));
        let line = Rect::from_min_max(
            Pos2::new(rect.left(), rect.bottom() - 3.0),
            Pos2::new(rect.right(), rect.bottom()),
        );
        p.rect_filled(line, 0.0, HEADER_LINE);
        p.text(
            Pos2::new(rect.left() + 20.0, rect.top() + 21.0),
            Align2::LEFT_CENTER,
            "PDF 发票图片转换工具",
            FontId::new(20.0, FontFamily::Proportional),
            WHITE,
        );
        p.text(
            Pos2::new(rect.left() + 20.0, rect.top() + 46.0),
            Align2::LEFT_CENTER,
            "批量转换 · 关键字裁剪 · PDF 合并 · 图片工具 · PDF 工具 · 设置自动记忆",
            FontId::new(11.0, FontFamily::Proportional),
            SUBTITLE,
        );
        p.text(
            Pos2::new(rect.right() - 20.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "v2.0",
            FontId::new(12.0, FontFamily::Proportional),
            SUBTITLE,
        );
    }

    fn path_card(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(WHITE)
            .stroke(Stroke::new(1.0, CARD_BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin { left: 16, right: 16, top: 12, bottom: 12 })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("文件路径").size(13.5).strong().color(PRIMARY));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(field_label("输入文件夹："));
                    let w = (ui.available_width() - 92.0).max(120.0);
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.input)
                            .hint_text("存放 PDF 发票的文件夹")
                            .desired_width(w)
                            .margin(Margin::symmetric(8, 6))
                            .font(FontId::new(13.0, FontFamily::Proportional)),
                    );
                    if r.changed() {
                        self.settings.set("input_dir", self.input.trim());
                    }
                    if secondary_button(ui, "浏览…", 76.0).clicked() {
                        self.browse_input();
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(field_label("输出文件夹："));
                    let w = (ui.available_width() - 92.0).max(120.0);
                    let r = ui.add(
                        egui::TextEdit::singleline(&mut self.output)
                            .hint_text("转换后的图片 / 合并后的 PDF 存放位置")
                            .desired_width(w)
                            .margin(Margin::symmetric(8, 6))
                            .font(FontId::new(13.0, FontFamily::Proportional)),
                    );
                    if r.changed() {
                        self.settings.set("output_dir", self.output.trim());
                    }
                    if secondary_button(ui, "浏览…", 76.0).clicked() {
                        self.browse_output();
                    }
                });
            });
    }

    fn tab_bar(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(TAB_BG)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(Margin::same(4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 0.0);
                    for i in 0..TABS.len() {
                        let selected = self.tab == i;
                        let text = RichText::new(TABS[i])
                            .size(13.5)
                            .color(if selected { PRIMARY } else { TAB_TEXT });
                        let btn = egui::Button::new(text)
                            .fill(if selected { WHITE } else { Color32::TRANSPARENT })
                            .stroke(Stroke::NONE)
                            .corner_radius(CornerRadius::same(6))
                            .min_size(Vec2::new(118.0, 28.0));
                        if ui.add(btn).clicked() && self.tab != i {
                            self.tab = i;
                            self.settings.set("last_tab", &i.to_string());
                        }
                    }
                });
            });
    }

    fn bottom_button(&mut self, ui: &mut egui::Ui, avail_h: f32, label: &str, tab: usize) {
        let rest = avail_h - 44.0 - 2.0;
        if rest > 0.0 {
            ui.add_space(rest);
        }
        let is_active = self.running && self.active_tab == tab;
        let text = if is_active { "取消" } else { label };
        let enabled = !self.running || is_active;
        let w = ui.available_width();
        if primary_button(ui, text, enabled, w, 44.0).clicked() {
            if self.running {
                self.request_cancel();
            } else {
                match tab {
                    0 => self.start_convert(),
                    1 => self.start_office(),
                    2 => self.start_merge(),
                    3 => self.start_image(),
                    4 => self.start_pdftool(),
                    _ => {}
                }
            }
        }
    }

    fn tab_convert(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(field_label("图片清晰度："));
            let mut idx = self.dpi_idx;
            egui::ComboBox::from_id_salt("dpi_combo")
                .selected_text(DPI_OPTIONS[idx].0)
                .width(180.0)
                .show_ui(ui, |ui| {
                    for (i, (label, _)) in DPI_OPTIONS.iter().enumerate() {
                        ui.selectable_value(&mut idx, i, *label);
                    }
                });
            if idx != self.dpi_idx {
                self.dpi_idx = idx;
                self.settings.set("dpi", &DPI_OPTIONS[idx].1.to_string());
            }
            ui.add_space(6.0);
            if secondary_button(ui, "关键词设置", 96.0).clicked() {
                self.kw_open = true;
            }
            ui.add_space(2.0);
            if secondary_button(ui, "范围裁切", 84.0).clicked() {
                self.crop_open = true;
            }
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                let mut v = self.crop_enabled;
                if ui
                    .checkbox(&mut v, RichText::new("启用关键字裁剪").size(13.0).color(TEXT))
                    .changed()
                {
                    self.crop_enabled = v;
                    self.settings.set("crop_enabled", if v { "1" } else { "0" });
                }
            });
        });
        ui.add_space(4.0);
        hint_card(ui, "使用说明", HINT_CONVERT);
        ui.add_space(4.0);
        let h = ui.available_height();
        self.bottom_button(ui, h, "开始转换", 0);
    }

    fn tab_office(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(field_label("转换类型："));
            let mut idx = self.office_idx;
            egui::ComboBox::from_id_salt("office_combo")
                .selected_text(OFFICE_LABELS[idx])
                .width(270.0)
                .show_ui(ui, |ui| {
                    for (i, label) in OFFICE_LABELS.iter().enumerate() {
                        ui.selectable_value(&mut idx, i, *label);
                    }
                });
            if idx != self.office_idx {
                self.office_idx = idx;
                self.settings.set("office_type", &idx.to_string());
            }
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                let applicable = self.office_idx <= 1;
                let mut v = self.ocr_enabled;
                let r = ui.add_enabled(
                    applicable,
                    egui::Checkbox::new(
                        &mut v,
                        RichText::new("OCR 识别扫描件（勾选后即使有文字层也走 OCR）")
                            .size(13.0)
                            .color(TEXT),
                    ),
                );
                if r.changed() {
                    self.ocr_enabled = v;
                    self.settings.set("ocr_enabled", if v { "1" } else { "0" });
                }
            });
        });
        ui.add_space(4.0);
        hint_card(ui, "使用说明", OFFICE_HINTS[self.office_idx]);
        ui.add_space(4.0);
        let h = ui.available_height();
        self.bottom_button(ui, h, "开始转换", 1);
    }

    fn tab_merge(&mut self, ui: &mut egui::Ui) {
        hint_card(ui, "合并说明", HINT_MERGE);
        let h = ui.available_height();
        self.bottom_button(ui, h, "开始合并", 2);
    }

    fn tab_image(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(field_label("操作："));
            let mut mode = self.image_mode;
            egui::ComboBox::from_id_salt("image_mode_combo")
                .selected_text(IMAGE_MODES[mode])
                .width(190.0)
                .show_ui(ui, |ui| {
                    for (i, label) in IMAGE_MODES.iter().enumerate() {
                        ui.selectable_value(&mut mode, i, *label);
                    }
                });
            if mode != self.image_mode {
                self.image_mode = mode;
                self.settings.set("img_mode", &mode.to_string());
            }
            ui.add_space(8.0);
            ui.label(field_label("目标格式："));
            let mut fmt = self.image_fmt;
            ui.add_enabled_ui(self.image_mode == 0, |ui| {
                egui::ComboBox::from_id_salt("image_fmt_combo")
                    .selected_text(imageops::OUT_FORMATS[fmt].to_uppercase())
                    .width(96.0)
                    .show_ui(ui, |ui| {
                        for (i, f) in imageops::OUT_FORMATS.iter().enumerate() {
                            ui.selectable_value(&mut fmt, i, f.to_uppercase());
                        }
                    });
            });
            if fmt != self.image_fmt {
                self.image_fmt = fmt;
                self.settings.set("img_fmt", &fmt.to_string());
            }
        });
        ui.add_space(4.0);
        hint_card(ui, "使用说明", IMAGE_HINTS[self.image_mode]);
        ui.add_space(4.0);
        let h = ui.available_height();
        self.bottom_button(ui, h, "开始处理", 3);
    }

    fn tab_pdftool(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(field_label("操作："));
            let mut idx = self.pdftool_idx;
            egui::ComboBox::from_id_salt("pdftool_combo")
                .selected_text(PDFTOOL_LABELS[idx])
                .width(210.0)
                .show_ui(ui, |ui| {
                    for (i, label) in PDFTOOL_LABELS.iter().enumerate() {
                        ui.selectable_value(&mut idx, i, *label);
                    }
                });
            if idx != self.pdftool_idx {
                self.pdftool_idx = idx;
                self.settings.set("pdftool_type", &idx.to_string());
            }
            ui.add_space(6.0);
            ui.label(field_label("每组合并页数："));
            let mut g = self.split_group;
            let gr = ui.add_enabled(
                self.pdftool_idx == 1,
                egui::DragValue::new(&mut g).range(2..=100).speed(0.25).suffix(" 页"),
            );
            if gr.changed() {
                self.split_group = g.clamp(2, 100);
                self.settings.set("split_group", &self.split_group.to_string());
            }
            ui.add_space(6.0);
            ui.label(field_label("密码："));
            let pwd_enabled = self.pdftool_idx == 2 || self.pdftool_idx == 3;
            let mut pw = self.pdf_pwd.clone();
            let pr = ui.add_enabled(
                pwd_enabled,
                egui::TextEdit::singleline(&mut pw)
                    .password(true)
                    .hint_text("加密/解密用（可留空）")
                    .desired_width(150.0)
                    .margin(Margin::symmetric(8, 6)),
            );
            if pr.changed() {
                self.pdf_pwd = pw;
                self.settings.set("pdf_pwd", &self.pdf_pwd);
            }
        });
        ui.add_space(4.0);
        hint_card(ui, "使用说明", PDFTOOL_HINTS[self.pdftool_idx]);
        ui.add_space(4.0);
        let h = ui.available_height();
        self.bottom_button(ui, h, "开始处理", 4);
    }

    fn bottom_card(&mut self, ui: &mut egui::Ui) {
        egui::Frame::new()
            .fill(WHITE)
            .stroke(Stroke::new(1.0, CARD_BORDER))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 12 })
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("处理进度与结果").size(13.5).strong().color(PRIMARY));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 260.0).max(180.0);
                    ui.add(
                        egui::ProgressBar::new(self.progress)
                            .desired_width(w)
                            .desired_height(20.0)
                            .fill(PRIMARY)
                            .animate(self.running),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::Label::new(RichText::new(self.status.as_str()).size(13.0).color(TEXT))
                            .truncate(),
                    );
                });
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(LOG_BG)
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt("log_scroll")
                            .max_height(150.0)
                            .min_scrolled_height(150.0)
                            .stick_to_bottom(true)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if self.logs.is_empty() {
                                    ui.label(
                                        RichText::new("处理日志将显示在这里…")
                                            .size(12.0)
                                            .color(LOG_PLACEHOLDER),
                                    );
                                } else {
                                    for line in &self.logs {
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(line.as_str())
                                                    .size(12.0)
                                                    .color(LOG_TEXT)
                                                    .font(FontId::new(12.0, FontFamily::Monospace)),
                                            )
                                            .wrap(),
                                        );
                                    }
                                }
                            });
                    });
            });
    }

    // ───────────────────────── 浮动窗口 ─────────────────────────

    fn keyword_window(&mut self, ctx: &egui::Context) {
        if !self.kw_open {
            return;
        }
        let mut open = true;
        let mut close = false;
        let mut add = false;
        let mut del = false;
        let mut rename: Option<usize> = None;
        let screen = ctx.content_rect();
        let pos = Pos2::new(screen.center().x - 235.0, (screen.center().y - 230.0).max(0.0));
        egui::Window::new("关键词设置")
            .collapsible(false)
            .resizable(true)
            .default_size([470.0, 440.0])
            .min_size([400.0, 380.0])
            .default_pos(pos)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.set_min_width(420.0);
                egui::Frame::new()
                    .fill(HINT_BG)
                    .stroke(Stroke::new(1.0, CARD_BORDER))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::same(8))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("kw_list")
                            .max_height(230.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                if self.rules.is_empty() {
                                    ui.label(
                                        RichText::new("暂无关键字，点击下方「＋ 添加关键字」开始。")
                                            .size(12.5)
                                            .color(HINT),
                                    );
                                }
                                let mut clicked: Option<usize> = None;
                                let mut dbl: Option<usize> = None;
                                for (i, r) in self.rules.iter().enumerate() {
                                    let text = format!("{}   ({}% – {}%)", r.keyword, r.top, r.bottom);
                                    let resp = ui.selectable_label(
                                        self.kw_selected == Some(i),
                                        RichText::new(text).size(13.0),
                                    );
                                    if resp.clicked() {
                                        clicked = Some(i);
                                    }
                                    if resp.double_clicked() {
                                        dbl = Some(i);
                                    }
                                }
                                if let Some(i) = clicked {
                                    self.kw_selected = Some(i);
                                }
                                if let Some(i) = dbl {
                                    rename = Some(i);
                                }
                            });
                    });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if secondary_button(ui, "＋ 添加关键字", 130.0).clicked() {
                        add = true;
                    }
                    if danger_button(ui, "删除", 64.0).clicked() {
                        del = true;
                    }
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary_button(ui, "关闭", 70.0).clicked() {
                            close = true;
                        }
                    });
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "提示：添加关键字（如“增值税电子发票”）后，点击主窗口的\n“范围裁切”按钮，为该关键字设置专属的保留范围。",
                    )
                    .size(11.5)
                    .color(HINT),
                );
            });
        if !open || close {
            self.kw_open = false;
        }
        if add {
            self.prompt = Some(PromptState {
                title: "添加关键字".to_string(),
                hint: "输入发票文件名关键字：\n（如“增值税电子发票”“数电票”“发票”）".to_string(),
                text: String::new(),
                action: PromptAction::AddKeyword,
                error: None,
                first_frame: true,
            });
        }
        if del {
            match self.kw_selected {
                None => self.warn("请先在列表中选择要删除的关键字"),
                Some(i) if i < self.rules.len() => {
                    let name = self.rules[i].keyword.clone();
                    self.push_box(
                        "提示",
                        format!("确定删除关键字“{name}”及其裁剪范围吗？"),
                        MsgKind::Warn,
                        Some(i),
                        None,
                    );
                }
                _ => {}
            }
        }
        if let Some(i) = rename {
            if i < self.rules.len() {
                self.prompt = Some(PromptState {
                    title: "重命名关键字".to_string(),
                    hint: "输入新的关键字名称：".to_string(),
                    text: self.rules[i].keyword.clone(),
                    action: PromptAction::RenameKeyword(i),
                    error: None,
                    first_frame: true,
                });
            }
        }
    }

    fn crop_window(&mut self, ctx: &egui::Context) {
        if !self.crop_open {
            return;
        }
        let n = self.rules.len();
        if n > 0 && self.crop_sel >= n {
            self.crop_sel = n - 1;
        }
        let sel = self.crop_sel.min(n.saturating_sub(1));
        let mut open = true;
        let mut close = false;
        let mut new_sel = sel;
        let mut refresh = false;
        let mut reset = false;
        let mut save_now = false;
        let mut top = if n > 0 { self.rules[sel].top } else { 0 };
        let mut bottom = if n > 0 { self.rules[sel].bottom } else { 100 };
        let screen = ctx.content_rect();
        let pos = Pos2::new(screen.center().x - 320.0, (screen.center().y - 390.0).max(0.0));
        egui::Window::new("范围裁切")
            .collapsible(false)
            .resizable(true)
            .default_size([640.0, 780.0])
            .min_size([500.0, 640.0])
            .default_pos(pos)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(field_label("关键字："));
                    let cur = if n > 0 {
                        self.rules[sel].keyword.clone()
                    } else {
                        "暂无关键字".to_string()
                    };
                    egui::ComboBox::from_id_salt("crop_kw_combo")
                        .selected_text(cur)
                        .width(220.0)
                        .show_ui(ui, |ui| {
                            for i in 0..n {
                                let kw = self.rules[i].keyword.clone();
                                ui.selectable_value(&mut new_sel, i, kw);
                            }
                        });
                    if secondary_button(ui, "刷新列表", 80.0).clicked() {
                        refresh = true;
                    }
                });
                ui.add_space(4.0);
                if n == 0 {
                    let h = (ui.available_height() - 70.0).max(180.0);
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), h),
                        egui::Sense::hover(),
                    );
                    ui.painter().text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        "暂无关键字：请先在“关键词设置”中添加",
                        FontId::new(14.0, FontFamily::Proportional),
                        HINT,
                    );
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary_button(ui, "关闭", 80.0).clicked() {
                            close = true;
                        }
                    });
                    return;
                }
                let preview_h = (ui.available_height() - 100.0).max(240.0);
                let (rect, resp) = ui.allocate_exact_size(
                    Vec2::new(ui.available_width(), preview_h),
                    egui::Sense::click_and_drag(),
                );
                let painter = ui.painter_at(rect);
                let page = crop_page_rect(rect);
                let ph = page.height();
                let top_y = page.top() + ph * top as f32 / 100.0;
                let bot_y = page.top() + ph * bottom as f32 / 100.0;
                painter.rect(
                    page,
                    CornerRadius::same(3),
                    WHITE,
                    Stroke::new(1.0, Color32::from_rgb(0xC9, 0xD4, 0xE4)),
                    egui::StrokeKind::Inside,
                );
                let mask = Color32::from_rgba_unmultiplied(23, 32, 47, 118);
                if top_y > page.top() {
                    painter.rect_filled(
                        Rect::from_min_max(page.min, Pos2::new(page.right(), top_y)),
                        0.0,
                        mask,
                    );
                }
                if bot_y < page.bottom() {
                    painter.rect_filled(
                        Rect::from_min_max(Pos2::new(page.left(), bot_y), page.max),
                        0.0,
                        mask,
                    );
                }
                let band = Rect::from_min_max(
                    Pos2::new(page.left(), top_y),
                    Pos2::new(page.right(), bot_y),
                );
                painter.rect_filled(band, 0.0, Color32::from_rgba_unmultiplied(59, 130, 246, 46));
                painter.rect_stroke(
                    band,
                    0.0,
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(59, 130, 246, 220)),
                    egui::StrokeKind::Inside,
                );
                let red = Color32::from_rgb(0xEF, 0x44, 0x44);
                let green = Color32::from_rgb(0x10, 0xB9, 0x81);
                painter.line_segment(
                    [Pos2::new(page.left(), top_y), Pos2::new(page.right(), top_y)],
                    Stroke::new(2.2, red),
                );
                painter.line_segment(
                    [Pos2::new(page.left(), bot_y), Pos2::new(page.right(), bot_y)],
                    Stroke::new(2.2, green),
                );
                for (y, c) in [(top_y, red), (bot_y, green)] {
                    for x in [page.left(), page.right()] {
                        painter.circle_filled(Pos2::new(x, y), 6.0, WHITE);
                        painter.circle_stroke(Pos2::new(x, y), 6.0, Stroke::new(2.0, c));
                    }
                }
                let lx = page.right() + 10.0;
                painter.text(
                    Pos2::new(lx, top_y),
                    Align2::LEFT_CENTER,
                    format!("上边界 {top}%"),
                    FontId::new(11.5, FontFamily::Proportional),
                    FIELD_LABEL,
                );
                painter.text(
                    Pos2::new(lx, bot_y),
                    Align2::LEFT_CENTER,
                    format!("下边界 {bottom}%"),
                    FontId::new(11.5, FontFamily::Proportional),
                    FIELD_LABEL,
                );
                painter.text(
                    page.center(),
                    Align2::CENTER_CENTER,
                    format!("保留区域 {}%（拖动红色/绿色边界线调整）", bottom - top),
                    FontId::new(12.0, FontFamily::Proportional),
                    PRIMARY,
                );
                if resp.drag_started() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let inside = p.y >= page.top() - 12.0
                            && p.y <= page.bottom() + 12.0
                            && p.x >= page.left() - 12.0
                            && p.x <= page.right() + 12.0;
                        if inside {
                            if (p.y - top_y).abs() <= 12.0 {
                                self.crop_drag = Some(0);
                            } else if (p.y - bot_y).abs() <= 12.0 {
                                self.crop_drag = Some(1);
                            }
                        }
                    }
                }
                if resp.dragged() {
                    if let (Some(d), Some(p)) = (self.crop_drag, resp.interact_pointer_pos()) {
                        let pct = (((p.y - page.top()) / ph) * 100.0).round() as i32;
                        if d == 0 {
                            let v = pct.clamp(0, bottom - 1);
                            if v != top {
                                top = v;
                                self.rules[sel].top = v;
                                self.crop_dirty = true;
                            }
                        } else {
                            let v = pct.clamp(top + 1, 100);
                            if v != bottom {
                                bottom = v;
                                self.rules[sel].bottom = v;
                                self.crop_dirty = true;
                            }
                        }
                    }
                }
                if resp.drag_stopped() {
                    self.crop_drag = None;
                    if self.crop_dirty {
                        save_now = true;
                        self.crop_dirty = false;
                    }
                }
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("上边界").size(12.5).color(TEXT));
                    let mut v = top;
                    if ui
                        .add(egui::DragValue::new(&mut v).range(0..=100).speed(0.25).suffix("%"))
                        .changed()
                        && v < bottom
                    {
                        top = v;
                        self.rules[sel].top = v;
                        save_now = true;
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new("下边界").size(12.5).color(TEXT));
                    let mut v2 = bottom;
                    if ui
                        .add(egui::DragValue::new(&mut v2).range(0..=100).speed(0.25).suffix("%"))
                        .changed()
                        && v2 > top
                    {
                        bottom = v2;
                        self.rules[sel].bottom = v2;
                        save_now = true;
                    }
                    ui.add_space(8.0);
                    if secondary_button(ui, "重置（整页）", 96.0).clicked() {
                        reset = true;
                    }
                });
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "当前关键字：{}（保留 {}% 高度）",
                            self.rules[sel].keyword,
                            bottom - top
                        ))
                        .size(12.0)
                        .color(HINT),
                    );
                    ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                        if secondary_button(ui, "关闭", 80.0).clicked() {
                            close = true;
                        }
                    });
                });
            });
        if new_sel != sel {
            self.crop_sel = new_sel;
            self.crop_drag = None;
            self.crop_dirty = false;
        }
        if refresh {
            if self.crop_sel >= self.rules.len() {
                self.crop_sel = self.rules.len().saturating_sub(1);
            }
        }
        if new_sel == sel {
            if reset && n > 0 {
                self.rules[sel].top = 0;
                self.rules[sel].bottom = 100;
                self.save_rules();
            }
            if save_now {
                self.save_rules();
            }
        }
        if close || !open {
            self.crop_open = false;
            self.crop_drag = None;
        }
    }

    fn prompt_window(&mut self, ctx: &egui::Context) {
        if self.prompt.is_none() {
            return;
        }
        let mut submit = false;
        let mut cancel = false;
        {
            let p = self.prompt.as_mut().unwrap();
            let resp = egui::Modal::new(egui::Id::unique("pdftool_prompt_modal")).show(ctx, |ui| {
                ui.set_width(400.0);
                ui.label(RichText::new(p.title.as_str()).size(15.0).strong().color(TEXT));
                ui.add_space(8.0);
                ui.label(RichText::new(p.hint.as_str()).size(12.5).color(FIELD_LABEL));
                ui.add_space(6.0);
                let r = ui.add(
                    egui::TextEdit::singleline(&mut p.text)
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8, 6))
                        .font(FontId::new(13.0, FontFamily::Proportional)),
                );
                if p.first_frame {
                    r.request_focus();
                    p.first_frame = false;
                }
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                if let Some(err) = &p.error {
                    ui.add_space(4.0);
                    ui.label(RichText::new(err.as_str()).size(12.0).color(DANGER));
                }
                ui.add_space(12.0);
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, "确定", true, 80.0, 32.0).clicked() {
                        submit = true;
                    }
                    ui.add_space(6.0);
                    if secondary_button(ui, "取消", 70.0).clicked() {
                        cancel = true;
                    }
                });
            });
            if resp.should_close() && !submit {
                cancel = true;
            }
        }
        if cancel {
            self.prompt = None;
        }
        if submit {
            self.submit_prompt();
        }
    }

    fn message_window(&mut self, ctx: &egui::Context) {
        if self.message.is_empty() {
            return;
        }
        let mb = self.message.front().unwrap();
        let title = mb.title.clone();
        let body = mb.body.clone();
        let confirm = mb.confirm_delete;
        let is_critical = mb.kind == MsgKind::Critical;
        let mut primary = false;
        let mut secondary = false;
        egui::Modal::new(egui::Id::unique("pdftool_message_modal")).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(
                RichText::new(title.as_str())
                    .size(15.0)
                    .strong()
                    .color(if is_critical { DANGER } else { TEXT }),
            );
            ui.add_space(8.0);
            ui.label(RichText::new(body.as_str()).size(13.0).color(TEXT));
            ui.add_space(14.0);
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if confirm.is_some() {
                    if primary_button(ui, "是", true, 72.0, 32.0).clicked() {
                        primary = true;
                    }
                    ui.add_space(6.0);
                    if secondary_button(ui, "否", 72.0).clicked() {
                        secondary = true;
                    }
                } else if primary_button(ui, "确定", true, 80.0, 32.0).clicked() {
                    primary = true;
                }
            });
        });
        if primary {
            let mb = self.message.pop_front().unwrap();
            if let Some(i) = mb.confirm_delete {
                self.delete_rule(i);
            }
            if let Some(p) = mb.open_after {
                open_dir(&p);
            }
        } else if secondary {
            self.message.pop_front();
        }
    }
}

fn crop_page_rect(rect: Rect) -> Rect {
    let ratio = 210.0 / 297.0;
    let avail_w = (rect.width() - 120.0).max(60.0);
    let avail_h = (rect.height() - 20.0).max(60.0);
    let mut page_h = avail_h;
    let mut page_w = page_h * ratio;
    if page_w > avail_w {
        page_w = avail_w;
        page_h = page_w / ratio;
    }
    Rect::from_center_size(
        Pos2::new(rect.left() + avail_w / 2.0 + 6.0, rect.center().y),
        Vec2::new(page_w, page_h),
    )
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_worker(&ctx);
        if self.running {
            ctx.request_repaint_after(Duration::from_millis(50));
        }

        egui::Panel::bottom("pdftool_bottom_panel")
            .resizable(false)
            .show_separator_line(false)
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin { left: 16, right: 16, top: 0, bottom: 14 }),
            )
            .show(ui, |ui| {
                self.bottom_card(ui);
            });

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(Margin::same(0)))
            .show(ui, |ui| {
                self.header(ui);
                egui::Frame::new()
                    .inner_margin(Margin { left: 16, right: 16, top: 10, bottom: 0 })
                    .show(ui, |ui| {
                        self.path_card(ui);
                        ui.add_space(6.0);
                        self.tab_bar(ui);
                        ui.add_space(6.0);
                        let w = ui.available_width();
                        let h = ui.available_height();
                        ui.allocate_ui_with_layout(
                            Vec2::new(w, h),
                            Layout::top_down(egui::Align::Min),
                            |ui| match self.tab {
                                0 => self.tab_convert(ui),
                                1 => self.tab_office(ui),
                                2 => self.tab_merge(ui),
                                3 => self.tab_image(ui),
                                _ => self.tab_pdftool(ui),
                            },
                        );
                    });
            });

        self.keyword_window(&ctx);
        self.crop_window(&ctx);
        self.prompt_window(&ctx);
        self.message_window(&ctx);
    }
}
