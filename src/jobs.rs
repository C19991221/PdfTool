//! 后台任务编排：日志 / 进度文案逐字对齐原版 Python 的 core/workers.py。
//!
//! 每个 run_* 在后台线程里执行，通过 emit(Event) 把日志和进度回传给 UI 线程；
//! 返回值是任务完成后的汇总（用于完成弹窗），Err 表示 worker 级失败。

use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use image::codecs::png::{CompressionType, FilterType as PngFilterType, PngEncoder};
use image::ImageEncoder;
use pdfium_render::prelude::{PdfRenderConfig, Pdfium};

use crate::office::{self, OfficeKind};
use crate::settings::CropRule;
use crate::{imageops, pdfium_util, pdfops};

/// 后台线程回传给 UI 的事件（日志行不带 [HH:MM:SS] 前缀，由 UI 添加）。
pub enum Event {
    Log(String),
    Progress(i32, String),
}

/// 任务完成后的汇总信息。
pub enum DoneKind {
    Convert { ok: usize, images: usize },
    Office { ok: usize, mode: String },
    Merge { pages: usize, out_path: String },
    Image { ok: usize, info: String },
    /// 图片合并为 PDF（原版 ImageToolWorker merge 分支：finished_ok(pages, out_path)）。
    ImageMerge { pages: usize, out_path: String },
    PdfTool { ok: usize },
}

fn basename(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

fn stem_of(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

/// 等价 Python int(done / max(total, 1) * 100)。
fn pct(done: usize, total: usize) -> i32 {
    ((done as f64) / (total.max(1) as f64) * 100.0) as i32
}

/// 等价原版 pdf_engine.match_crop_range：按规则顺序，文件名（不含扩展名）包含关键字即命中。
pub fn match_crop_range(filename: &str, rules: &[CropRule]) -> Option<(i32, i32)> {
    let stem = Path::new(filename)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| filename.to_string());
    for r in rules {
        if !r.keyword.is_empty() && stem.contains(&r.keyword) {
            return Some((r.top, r.bottom));
        }
    }
    None
}

/// 用 pdfium 统计页数（打不开的文件按 0 页计，宽松处理，与原版 count_total_pages 一致）。
fn count_pages(pdfium: &Pdfium, path: &Path) -> usize {
    match pdfium.load_pdf_from_file(path, None) {
        Ok(doc) => doc.pages().len() as usize,
        Err(_) => 0,
    }
}

fn save_png(img: &image::DynamicImage, out_path: &Path) -> Result<(), String> {
    let file = std::fs::File::create(out_path).map_err(|e| e.to_string())?;
    let writer = BufWriter::new(file);
    let encoder = PngEncoder::new_with_quality(writer, CompressionType::Fast, PngFilterType::Adaptive);
    encoder
        .write_image(img.as_bytes(), img.width(), img.height(), img.color().into())
        .map_err(|e| e.to_string())
}

/// 把一页渲染成 RGB 图，并按裁切百分比（top..bottom，页面高度百分比）裁出保留带。
fn render_page_image(
    page: &pdfium_render::prelude::PdfPage<'_>,
    cfg: &PdfRenderConfig,
    crop: Option<(i32, i32)>,
    scale: f32,
) -> Result<image::DynamicImage, String> {
    let img = page.render_with_config(cfg).and_then(|b| b.as_image()).map_err(|e| e.to_string())?;
    let Some((top, bottom)) = crop else { return Ok(img) };
    let top = top.clamp(0, 100);
    let bottom = bottom.clamp(0, 100);
    if top == 0 && bottom == 100 {
        return Ok(img);
    }
    let h = img.height();
    let w = img.width();
    // 原版 PyMuPDF：clip 的 y0 = page_h * top%，高度 = page_h * (bottom-top)%，矩阵按 dpi/72 放大。
    // fitz 用 ceil 取整像素尺寸；y0 偏移按 floor 取整（与实测 10%–90% @200DPI → 1653x1872 一致）。
    let h_pt = page.height().value as f32;
    let top_px = (h_pt * top as f32 / 100.0 * scale).floor() as u32;
    let crop_h = (h_pt * (bottom - top) as f32 / 100.0 * scale).ceil() as u32;
    let y0 = top_px.min(h.saturating_sub(1));
    let y1 = (top_px + crop_h).min(h).max(y0 + 1);
    Ok(img.crop_imm(0, y0, w, y1 - y0))
}

/// PDF → 图片（对齐 ConvertWorker.run + pdf_engine.pdf_to_images）。
pub fn run_convert(
    pdfs: &[PathBuf],
    out_dir: &Path,
    dpi: u32,
    rules: &[CropRule],
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event),
) -> Result<DoneKind, String> {
    let start = Instant::now();
    let pdfium = pdfium_util::load_pdfium()?;
    let n = pdfs.len();
    let total_pages: usize = pdfs.iter().map(|p| count_pages(&pdfium, p)).sum();
    let mut done_pages = 0usize;
    let mut file_ok = 0usize;
    let mut img_count = 0usize;
    let scale = dpi as f32 / 72.0;

    for (idx, pdf_path) in pdfs.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let name = basename(pdf_path);
        let stem = stem_of(pdf_path);
        let crop = match_crop_range(&name, rules);
        let crop_tag = match crop {
            Some((top, bottom)) => format!("  [关键字裁剪 {top}%–{bottom}%]"),
            None => "  [整页输出]".to_string(),
        };
        emit(Event::Log(format!("▸ 转换 {name}{crop_tag}")));

        let result: Result<(usize, String), String> = (|| {
            let doc = pdfium.load_pdf_from_file(pdf_path, None).map_err(|e| e.to_string())?;
            let total = doc.pages().len() as usize;
            let cfg = PdfRenderConfig::new().scale_page_by_factor(scale);
            let mut count = 0usize;
            let mut first = String::new();
            for (pi, page) in doc.pages().iter().enumerate() {
                let img = render_page_image(&page, &cfg, crop, scale)?;
                let out_name = format!("{stem}_第{:03}页.png", pi + 1);
                let out_path = out_dir.join(&out_name);
                save_png(&img, &out_path).map_err(|e| format!("保存 {} 失败：{e}", out_name))?;
                count += 1;
                if first.is_empty() {
                    first = out_name;
                }
                done_pages += 1;
                emit(Event::Progress(
                    pct(done_pages, total_pages).clamp(0, 100),
                    format!("{}/{}  {}  ·  第 {}/{} 页", idx + 1, n, name, pi + 1, total),
                ));
            }
            Ok((count, first))
        })();

        match result {
            Ok((count, first)) => {
                file_ok += 1;
                img_count += count;
                emit(Event::Log(format!("  ✔ 完成 {count} 张 → {first} 等")));
            }
            Err(e) => {
                emit(Event::Log(format!("  ✘ 失败：{e}")));
                done_pages += count_pages(&pdfium, pdf_path);
            }
        }
    }

    emit(Event::Log(format!(
        "✅ 转换结束：{file_ok}/{n} 个文件，共 {img_count} 张图片，耗时 {:.1} 秒",
        start.elapsed().as_secs_f64()
    )));
    Ok(DoneKind::Convert { ok: file_ok, images: img_count })
}

/// PDF ↔ Word/Excel：全部日志/进度由 office 模块（Python 后端）产生。
pub fn run_office(
    files: &[PathBuf],
    out_dir: &Path,
    kind: OfficeKind,
    use_ocr: bool,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event),
) -> Result<DoneKind, String> {
    let emit = std::cell::RefCell::new(emit);
    let mut log = |s: String| (*emit.borrow_mut())(Event::Log(s));
    let mut progress = |p: i32, s: String| (*emit.borrow_mut())(Event::Progress(p.clamp(0, 100), s));
    let outcome = office::run_office_batch(files, out_dir, kind, use_ocr, cancel, &mut log, &mut progress)?;
    Ok(DoneKind::Office { ok: outcome.ok, mode: outcome.mode })
}

/// 合并 PDF（对齐 MergeWorker）。
pub fn run_merge(
    pdfs: &[PathBuf],
    out_path: &Path,
    emit: &mut dyn FnMut(Event),
) -> Result<DoneKind, String> {
    let start = Instant::now();
    let total = pdfs.len();
    emit(Event::Log(format!("开始合并 {total} 个 PDF 文件…")));
    let pages = {
        let mut cb = |done: usize, n: usize, fname: &str| {
            emit(Event::Progress(pct(done, total).clamp(0, 100), format!("正在合并 {done}/{n}：{fname}")));
            emit(Event::Log(format!("  + {fname}")));
        };
        pdfops::merge_pdfs(pdfs, out_path, &mut cb)?
    };
    emit(Event::Log(format!(
        "✅ 合并完成：共 {pages} 页，耗时 {:.1} 秒",
        start.elapsed().as_secs_f64()
    )));
    Ok(DoneKind::Merge { pages, out_path: out_path.to_string_lossy().into_owned() })
}

/// 图片合并为 PDF（对齐 ImageToolWorker 的 merge 分支）。
pub fn run_image_merge(
    images: &[PathBuf],
    out_path: &Path,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event),
) -> Result<DoneKind, String> {
    let start = Instant::now();
    let n = images.len();
    emit(Event::Log(format!("开始合并 {n} 张图片 → PDF…")));
    let pages = {
        let mut cb = |done: usize, total: usize, fname: &str| {
            emit(Event::Progress(pct(done, total).clamp(0, 100), format!("正在合并 {done}/{total}：{fname}")));
            emit(Event::Log(format!("  + {fname}")));
        };
        imageops::images_to_pdf(images, out_path, &mut cb, cancel)?
    };
    emit(Event::Log(format!(
        "✅ 合并完成：{pages} 页，耗时 {:.1} 秒",
        start.elapsed().as_secs_f64()
    )));
    Ok(DoneKind::ImageMerge { pages, out_path: out_path.to_string_lossy().into_owned() })
}

/// 图片批量格式转换（对齐 ImageToolWorker 的 convert 分支）。
pub fn run_image_convert(
    images: &[PathBuf],
    out_dir: &Path,
    fmt: &str,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event),
) -> Result<DoneKind, String> {
    let start = Instant::now();
    let n = images.len();
    let fmt = fmt.to_lowercase();
    emit(Event::Log(format!("开始转换 {n} 张图片 → {fmt}…")));
    let (ok, errors) = {
        let mut cb = |done: usize, total: usize, fname: &str| {
            emit(Event::Progress(pct(done, total).clamp(0, 100), format!("正在转换 {done}/{total}：{fname}")));
            emit(Event::Log(format!("  ✔ {fname}")));
        };
        imageops::convert_images(images, out_dir, &fmt, &mut cb, cancel)
    };
    for err in &errors {
        emit(Event::Log(format!("  ✘ 失败：{err}")));
    }
    emit(Event::Log(format!(
        "✅ 转换结束：{ok}/{n} 张，耗时 {:.1} 秒",
        start.elapsed().as_secs_f64()
    )));
    Ok(DoneKind::Image { ok, info: format!("{fmt} 格式") })
}

/// PDF 工具：拆分 / 加密 / 解密 / TXT（对齐 PdfToolWorker）。
/// kind_idx：0=拆分（逐页） 1=拆分（每 N 页一组） 2=加密 3=解密 4=转 TXT。
pub fn run_pdftool(
    pdfs: &[PathBuf],
    out_dir: &Path,
    kind_idx: usize,
    password: &str,
    group_size: usize,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Event),
) -> Result<DoneKind, String> {
    let start = Instant::now();
    let n = pdfs.len();
    let mut ok = 0usize;

    for (idx, f) in pdfs.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let name = basename(f);
        let stem = stem_of(f);
        let mut is_ok = false;
        let mut skipped = false;

        let result: Result<(), String> = (|| match kind_idx {
            0 | 1 => {
                let group = if kind_idx == 1 { group_size.max(1) } else { 1 };
                let tag = if group > 1 { format!("（每 {group} 页一组）") } else { "（逐页）".to_string() };
                emit(Event::Log(format!("▸ 拆分 {name}{tag}")));
                let outs = {
                    let mut cb = |done: usize, total: usize, _fname: &str| {
                        emit(Event::Progress(
                            pct(done, total).clamp(0, 100),
                            format!("{}/{}  {}  ·  {}/{}", idx + 1, n, name, done, total),
                        ));
                    };
                    pdfops::split_pdf(f, out_dir, group, &mut cb)?
                };
                emit(Event::Log(format!("  ✔ 生成 {} 个文件", outs.len())));
                Ok(())
            }
            2 => {
                if password.is_empty() {
                    emit(Event::Log(format!("  ✘ {name}：未设置密码，跳过")));
                    skipped = true;
                    return Ok(());
                }
                emit(Event::Log(format!("▸ 加密 {name}（AES-256）")));
                let out = out_dir.join(format!("{stem}_加密.pdf"));
                pdfops::encrypt_pdf(f, &out, password)?;
                emit(Event::Log(format!("  ✔ 完成 → {stem}_加密.pdf")));
                Ok(())
            }
            3 => {
                if password.is_empty() {
                    emit(Event::Log(format!("  ✘ {name}：未设置密码，跳过")));
                    skipped = true;
                    return Ok(());
                }
                emit(Event::Log(format!("▸ 解密 {name}")));
                let out = out_dir.join(format!("{stem}_解密.pdf"));
                pdfops::decrypt_pdf(f, &out, password)?;
                emit(Event::Log(format!("  ✔ 完成 → {stem}_解密.pdf")));
                Ok(())
            }
            _ => {
                let out = out_dir.join(format!("{stem}.txt"));
                emit(Event::Log(format!("▸ 提取文字 {name} → TXT")));
                let chars = {
                    let mut cb = |done: usize, total: usize, _fname: &str| {
                        emit(Event::Progress(
                            pct(done, total).clamp(0, 100),
                            format!("{}/{}  {}  ·  {}/{} 页", idx + 1, n, name, done, total),
                        ));
                    };
                    pdfops::pdf_to_txt(f, &out, &mut cb, cancel)?
                };
                if chars == 0 {
                    emit(Event::Log(format!(
                        "  ⚠ {name} 未提取到文字（可能为扫描件，请用「PDF ↔ Word/Excel」的 OCR 功能）"
                    )));
                } else {
                    emit(Event::Log(format!("  ✔ 完成 → {stem}.txt（{chars} 字符）")));
                }
                Ok(())
            }
        })();

        match result {
            Ok(()) => {
                if !skipped {
                    is_ok = true;
                }
            }
            Err(e) => emit(Event::Log(format!("  ✘ 失败：{e}"))),
        }
        if is_ok {
            ok += 1;
        }
    }

    emit(Event::Log(format!(
        "✅ 处理结束：{ok}/{n} 个文件，耗时 {:.1} 秒",
        start.elapsed().as_secs_f64()
    )));
    Ok(DoneKind::PdfTool { ok })
}

/// 供 UI 在开始任务前做一次后端预检（可选）。
pub fn office_backend_available() -> bool {
    office::backend_available()
}
